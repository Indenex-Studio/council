import { tick } from "svelte";
import { api, onEvent, type Decision, type ProjectChat, type ThreadEvent, type ThreadView } from "./api.svelte";

export const PAGE = 40;

// Keep unsent work in memory across keyed mounts, including uploads still in flight.
class Draft {
  text = $state("");
  pending = $state<{ id: string; url: string }[]>([]);
  adding = $state(0);
}
const drafts = new Map<string, Draft>();
export function draftFor(key: string) {
  let draft = drafts.get(key);
  if (!draft) drafts.set(key, draft = new Draft());
  return draft;
}

export function anchor(s?: HTMLElement) {
  if (!s) return;
  const top = s.getBoundingClientRect().top;
  const el = [...s.querySelectorAll<HTMLElement>("[data-item]")].find(e => e.getBoundingClientRect().bottom >= top);
  const y = el?.getBoundingClientRect().top;
  const height = s.scrollHeight;
  return () => {
    if (!s.isConnected) return;
    s.scrollTop += el?.isConnected && y !== undefined ? el.getBoundingClientRect().top - y : s.scrollHeight - height;
  };
}

// The backend only persists completed replies. Keep unfinished text across switches,
// even while the originating component is unmounted. Only copy matching thread IDs
// into a view once its snapshot establishes which seats belong to it.
const streams = new Map<string, string>();
const observers = new Set<(e: ThreadEvent) => void>();
let listening = false;
function ended(e: ThreadEvent) {
  return (e.kind === "item" && e.item.kind === "assistant") ||
    (e.kind === "status" && !["working", "starting", "waiting_for_you"].includes(e.status));
}
function observe(cb: (e: ThreadEvent) => void) {
  observers.add(cb);
  if (!listening) {
    listening = true;
    void onEvent<ThreadEvent>("thread-event", e => {
      if (e.kind === "delta") streams.set(e.thread_id, (streams.get(e.thread_id) ?? "") + e.text);
      else if (ended(e)) streams.delete(e.thread_id);
      for (const notify of observers) notify(e);
    }).catch(() => { listening = false; });
  }
  return () => observers.delete(cb);
}

// One owner per mounted chat. A disposed owner can never publish into a later A → B → A visit.
export class Timeline<T extends ProjectChat | ThreadView> {
  view = $state.raw<T | null>(null);
  live = $state<Record<string, string>>({});
  error = $state("");
  loading = $state(false);
  gitReady = $state(false);
  active = true;
  private request = 0;
  private gitRequest = 0;
  private limit: number | undefined = PAGE;
  private timer?: ReturnType<typeof setTimeout>;
  private restore = false;
  private git?: Pick<ThreadView, "dirty" | "delivery">;

  constructor(readonly id: string, private worker: boolean, private scroller: () => HTMLElement | undefined) {}

  start() {
    const stop = observe(e => this.event(e));
    const decisions = this.worker ? null : onEvent<{ decision: Decision }>("decision", e => {
      if (e.decision.project_id === this.id) this.schedule();
    });
    void this.refresh();
    return () => {
      this.active = false;
      clearTimeout(this.timer);
      stop();
      void decisions?.then(unsubscribe => unsubscribe());
    };
  }

  private schedule() {
    if (this.timer || !this.active) return;
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.refresh();
    }, 100);
  }

  event(e: ThreadEvent) {
    if (!this.active) return;
    const v = this.view;
    const id = e.thread_id;
    if (this.worker && id !== this.id) return;
    if (v && "coordinator" in v && v.coordinator?.id !== id && v.reviewer?.id !== id) return;
    if (!v && e.kind === "delta") return;
    if (e.kind === "delta") {
      this.live[id] = streams.get(id) ?? (this.live[id] ?? "") + e.text;
      return;
    }
    if (e.kind === "activity" || e.kind === "plan") {
      if (v && "thread" in v) {
        const patch = e.kind === "plan" ? { plan: e.plan } : { last_activity: e.text };
        this.view = { ...v, thread: { ...v.thread, ...patch } };
      }
      return;
    }
    if (ended(e)) delete this.live[id];
    // Keep the first visible row when new items arrive while reading older history.
    if (e.kind === "item" && this.limit && v && !v.items.some(i => i.id === e.item.id)) this.limit++;
    if (this.worker && e.kind === "status") void this.metadata();
    if (v && "thread" in v && (e.kind === "item" || e.kind === "item_updated")) {
      const items = v.items.slice();
      const index = items.findIndex(i => i.id === e.item.id);
      if (index >= 0) items[index] = e.item;
      else if (e.kind === "item") items.push(e.item);
      this.view = { ...v, items };
      // Don't let an in-flight snapshot undo this event. Retry the expanded window.
      if (!this.loading) return;
      this.request++;
    }
    this.schedule();
  }

  private async metadata() {
    const request = ++this.gitRequest;
    try {
      const { dirty, delivery } = await api.threadGet(this.id, 0);
      if (!this.active || request !== this.gitRequest) return;
      this.git = { dirty, delivery };
      if (this.view) this.view = { ...this.view, ...this.git };
      this.gitReady = true;
    } catch (e) {
      if (this.active && request === this.gitRequest) this.error = String(e);
    }
  }

  older(all = false) {
    this.scroller()?.dispatchEvent(new Event("unpin"));
    this.limit = all ? undefined : (this.limit ?? 0) + PAGE;
    this.restore = !all;
    return this.refresh();
  }

  async refresh() {
    if (!this.active) return;
    const request = ++this.request;
    this.loading = true;
    this.error = "";
    try {
      const v = this.worker ? await api.threadGet(this.id, this.limit) : await api.projectChat(this.id, this.limit);
      if (!this.active || request !== this.request) return;
      const restore = this.restore ? anchor(this.scroller()) : undefined;
      this.restore = false;
      const ids = "thread" in v ? [v.thread.id] : [v.coordinator?.id, v.reviewer?.id];
      this.live = Object.fromEntries(ids.flatMap(id => id && streams.has(id) ? [[id, streams.get(id)!]] : []));
      this.view = { ...v, ...this.git } as T;
      if (this.worker && !this.gitRequest) void this.metadata();
      if (restore) {
        await tick();
        restore();
      }
    } catch (e) {
      if (this.active && request === this.request) this.error = String(e);
    } finally {
      if (this.active && request === this.request) this.loading = false;
    }
  }
}
