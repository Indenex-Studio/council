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
    const subscriptions = [onEvent<ThreadEvent>("thread-event", e => this.event(e))];
    if (!this.worker) subscriptions.push(onEvent<{ decision: Decision }>("decision", e => {
      if (e.decision.project_id === this.id) this.schedule();
    }));
    void this.refresh();
    return () => {
      this.active = false;
      clearTimeout(this.timer);
      for (const sub of subscriptions) void sub.then(stop => stop());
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
    if (this.worker ? id !== this.id : v && "coordinator" in v && v.coordinator?.id !== id && v.reviewer?.id !== id) return;
    if (e.kind === "delta") {
      this.live[id] = (this.live[id] ?? "") + e.text;
      return;
    }
    if (e.kind === "activity" || e.kind === "plan") {
      if (v && "thread" in v) {
        const patch = e.kind === "plan" ? { plan: e.plan } : { last_activity: e.text };
        this.view = { ...v, thread: { ...v.thread, ...patch } };
      }
      return;
    }
    if ((e.kind === "item" && e.item.kind === "assistant") ||
        (e.kind === "status" && !["working", "starting", "waiting_for_you"].includes(e.status))) delete this.live[id];
    // Keep the first visible row when new items arrive while reading older history.
    if (e.kind === "item" && this.limit && v && !v.items.some(i => i.id === e.item.id)) this.limit++;
    if (this.worker && e.kind === "status") void this.metadata();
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
    this.restore = true;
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
