import type { ChatView, ProjectChat, ThreadView, ThreadEvent } from "./api.svelte";

export type History = ChatView | ProjectChat | ThreadView;
type Seat = ThreadView["thread"];
export type Progress = Partial<Pick<Seat, "cloud_monitor" | "cloud_status" | "plan" | "last_activity" | "status" | "error" | "generation" | "session_id">>;

export function seatFor(v: ProjectChat | ThreadView, id: string) {
  const t = "thread" in v ? v.thread : v.coordinator?.id === id ? v.coordinator : v.reviewer;
  return t?.id === id ? t : undefined;
}

export function progressPatch(e: ThreadEvent): Progress | undefined {
  if (e.kind === "cloud_monitor") return { cloud_monitor: e.monitor, cloud_status: e.cloud_status, session_id: e.session_id };
  if (e.kind === "activity") return { last_activity: e.text };
  if (e.kind === "plan") return { plan: e.plan };
  if (e.kind === "status") {
    const patch: Progress = { status: e.status, error: e.error ?? null };
    if (e.cloud_status !== undefined) patch.cloud_status = e.cloud_status;
    if (e.status === "cloud_pending" && e.session_id) patch.session_id = e.session_id;
    if (e.status !== "working" && e.status !== "waiting_for_you") patch.last_activity = null;
    return patch;
  }
}

// Persisted items can also originate outside a runner (e.g. a user message).
export function matchesRun(t: Seat, e: ThreadEvent) {
  return (!e.project_id || t.project_id === e.project_id) &&
    (e.account_id === undefined || t.account_id === e.account_id) &&
    (e.generation === t.generation || (e.generation === undefined && (e.kind === "item" || e.kind === "item_updated")));
}

// Only a status from the same account may advance a preview to a new run.
// A changed account requires a fresh snapshot and a new cache scope.
export function restartPatch(t: Seat, e: ThreadEvent): Progress | undefined {
  if (e.kind !== "status" || e.project_id !== t.project_id || !e.account_id || e.account_id !== t.account_id ||
      e.generation === undefined || e.generation <= (t.generation ?? -1)) return;
  return { generation: e.generation, session_id: t.cloud ? t.session_id : null, last_activity: null, plan: null };
}

export function withProgress<T extends ProjectChat | ThreadView>(view: T, id: string, patch: Progress): T {
  if ("thread" in view) {
    return view.thread.id === id ? { ...view, thread: { ...view.thread, ...patch } } : view;
  }
  for (const role of ["coordinator", "reviewer"] as const) {
    const seat = view[role];
    if (seat?.id !== id) continue;
    const next = { ...view, [role]: { ...seat, ...patch } };
    // Idle local CLIs may still be attached. Preserve that flag until a
    // process start or exit establishes it, or a snapshot confirms it.
    if (patch.status) {
      const key = role === "coordinator" ? "coordinator_running" : "reviewer_running";
      if (["starting", "working", "waiting_for_you"].includes(patch.status)) next[key] = true;
      else if (["stopped", "done", "failed"].includes(patch.status)) next[key] = false;
    }
    return next;
  }
  return view;
}

export type Kind = "project" | "thread" | "chat";
export type Removal = { kind: Kind; id: string; threads?: string[] } | null;
type Entry = { limit: number; key: string; scope: string; view: History; bytes: number; project?: string };

// Webview session only. No storage, shared worker or serialization to disk.
// Count UTF-16 JSON bytes as a conservative payload budget, not a JS heap measurement.
export class HistoryCache {
  private entries = new Map<string, Entry>();
  private bytes = 0;
  constructor(private capacity = 12, private budget = 8 * 1024 * 1024) {}

  private remove(key: string) {
    const entry = this.entries.get(key);
    if (entry) this.bytes -= entry.bytes;
    this.entries.delete(key);
  }

  get<T extends History>(kind: Kind, id: string, scope = ""): T | undefined {
    const key = kind + ":" + id;
    const e = this.entries.get(key);
    if (!e) return;
    if (e.scope !== scope) {
      this.remove(key);
      return;
    }
    this.entries.delete(key);
    this.entries.set(key, e);
    return e.view as T;
  }

  windowSize(kind: Kind, id: string) {
    return this.entries.get(kind + ":" + id)?.limit ?? PAGE;
  }

  put(id: string, view: History, scope = "", limit = PAGE) {
    // The caller only passes bounded windows, never the full search result.
    const kind = "chat" in view ? "chat" : "thread" in view ? "thread" : "project";
    const key = kind + ":" + id;
    this.remove(key);
    const project = "chat" in view ? view.chat.project_id ?? undefined : "thread" in view ? view.thread.project_id : id;
    const bytes = 2 * (key.length + scope.length + JSON.stringify(view).length);
    if (bytes > this.budget) return;
    this.entries.set(key, { key, scope, view, project, bytes, limit });
    this.bytes += bytes;
    while (this.entries.size > this.capacity || this.bytes > this.budget) this.remove(this.entries.keys().next().value!);
  }

  drop(kind: Kind, id: string) {
    this.remove(kind + ":" + id);
  }

  forget(removal: Removal) {
    for (const e of this.entries.values()) {
      if (!removal || e.key === removal.kind + ":" + removal.id ||
          (removal.kind === "project" && e.project === removal.id)) this.remove(e.key);
    }
  }

  // Keep the warm preview current even while a seat is offscreen. Account
  // for the changed fields without serializing the message history per event.
  progress(event: ThreadEvent) {
    const fields = progressPatch(event);
    if (!fields) return;
    for (const entry of this.entries.values()) {
      const view = entry.view;
      if ("chat" in view) continue;
      const thread = seatFor(view, event.thread_id);
      if (!thread) continue;
      const restart = restartPatch(thread, event);
      if (!restart && !matchesRun(thread, event)) {
        if (event.project_id === thread.project_id && (event.generation ?? -1) > (thread.generation ?? -1)) this.remove(entry.key);
        continue;
      }
      const patch = restart ? { ...restart, ...fields } : fields;
      const previous = Object.fromEntries(Object.keys(patch).map(k => [k, thread[k as keyof Progress]]));
      const next = withProgress(view, event.thread_id, patch);
      let change = 2 * (JSON.stringify(patch).length - JSON.stringify(previous).length);
      if (patch.status && "coordinator" in view && "coordinator" in next) {
        for (const key of ["coordinator_running", "reviewer_running"] as const) {
          if (next[key] !== view[key]) change += 2 * (JSON.stringify({ [key]: next[key] }).length - JSON.stringify({ [key]: view[key] }).length);
        }
      }
      entry.bytes += change;
      this.bytes += change;
      if (this.bytes > this.budget) this.remove(entry.key);
      else entry.view = next;
    }
  }

  // Final text replaces a stream even when its owner is offscreen. A patched
  // snapshot is provisional until the next authoritative merge from SQLite.
  item(event: ThreadEvent) {
    if (event.kind !== "item" && event.kind !== "item_updated") return;
    const item = event.item;
    if (item.thread_id !== event.thread_id) return;
    for (const entry of [...this.entries.values()]) {
      const v = entry.view;
      if ("chat" in v) continue;
      const seat = seatFor(v, item.thread_id);
      if (!seat || !matchesRun(seat, event)) continue;
      const items = v.items.slice();
      const index = items.findIndex(i => i.id === item.id);
      if (index >= 0 && event.kind === "item") continue;
      if (index >= 0) items[index] = item;
      else if (event.kind === "item") {
        if ("coordinator" in v && item.data?.chat && items.some(i => i.data?.chat === item.data?.chat)) continue;
        items.push(item);
        if ("coordinator" in v) items.sort((a, b) => a.created_at - b.created_at ||
          Number(a.thread_id !== v.coordinator?.id) - Number(b.thread_id !== v.coordinator?.id));
      } else continue;
      this.put("thread" in v ? v.thread.id : entry.project!, {
        ...v, revision: "", has_older: v.has_older || items.length > entry.limit, items: items.slice(-entry.limit),
      }, entry.scope, entry.limit);
    }
  }
}

export const PAGE = 40;
export const MAX_WINDOW = 3 * PAGE;
export const historyCache = new HistoryCache();
const observers = new Set<(removal: Removal) => void>();
export function onForget(cb: (removal: Removal) => void) {
  observers.add(cb);
  return () => observers.delete(cb);
}
// A group chat can move to another project. Unlike a removal, its history stays.
const movers = new Set<(chat: string, projectId: string | null) => void>();
export function onMove(cb: (chat: string, projectId: string | null) => void) {
  movers.add(cb);
  return () => movers.delete(cb);
}
/** Report the project a chat is confirmed to be in now, moved or not. */
export function chatIn(chat: string, projectId: string | null) {
  for (const cb of movers) cb(chat, projectId);
}
export function forgetHistory(removal: Removal) {
  historyCache.forget(removal);
  for (const cb of observers) cb(removal);
}
