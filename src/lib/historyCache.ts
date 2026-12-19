import type { ChatView, ProjectChat, ThreadView, ThreadEvent } from "./api.svelte";

export type History = ChatView | ProjectChat | ThreadView;
export type Progress = Partial<Pick<ThreadView["thread"], "plan" | "last_activity">>;

export function withProgress<T extends ProjectChat | ThreadView>(view: T, id: string, patch: Progress): T {
  if ("thread" in view) {
    return view.thread.id === id ? { ...view, thread: { ...view.thread, ...patch } } : view;
  }
  for (const role of ["coordinator", "reviewer"] as const) {
    const seat = view[role];
    if (seat?.id === id) return { ...view, [role]: { ...seat, ...patch } };
  }
  return view;
}

export type Kind = "project" | "thread" | "chat";
export type Removal = { kind: Kind; id: string } | null;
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
    if (event.kind !== "activity" && event.kind !== "plan") return;
    const patch = event.kind === "plan" ? { plan: event.plan } : { last_activity: event.text };
    for (const entry of this.entries.values()) {
      const view = entry.view;
      if ("chat" in view) continue;
      const thread = "thread" in view ? view.thread :
        view.coordinator?.id === event.thread_id ? view.coordinator : view.reviewer;
      if (thread?.id !== event.thread_id) continue;
      const previous = event.kind === "plan" ? { plan: thread.plan } : { last_activity: thread.last_activity };
      const change = 2 * (JSON.stringify(patch).length - JSON.stringify(previous).length);
      entry.bytes += change;
      this.bytes += change;
      if (this.bytes > this.budget) this.remove(entry.key);
      else entry.view = withProgress(view, event.thread_id, patch);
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
      if ("thread" in v ? v.thread.id !== item.thread_id :
          v.coordinator?.id !== item.thread_id && v.reviewer?.id !== item.thread_id) continue;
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
export function forgetHistory(removal: Removal) {
  historyCache.forget(removal);
  for (const cb of observers) cb(removal);
}
