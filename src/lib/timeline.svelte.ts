import { tick } from "svelte";
import { api, onEvent, type Decision, type ProjectChat, type ThreadEvent, type ThreadView } from "./api.svelte";

import { historyCache, onForget, PAGE, MAX_WINDOW, withProgress, type Progress } from "./historyCache";
export { PAGE };

// Keep unsent work in memory across keyed mounts, including uploads still in flight.
class Draft {
  private value = $state("");
  revision = 0;
  posting = $state(false);
  postError = $state("");
  get text() { return this.value; }
  set text(value: string) {
    if (this.value !== value) this.revision++;
    this.value = value;
  }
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
onForget(removal => {
  if (!removal) {
    drafts.clear();
    streams.clear();
    return;
  }
  const { kind, id } = removal;
  if (kind === "thread") streams.delete(id);
  if (kind === "chat") {
    drafts.delete("ask:" + id);
    for (const key of drafts.keys()) {
      if (key === "group:" + id || key.startsWith("group:" + id + ":")) drafts.delete(key);
    }
  } else drafts.delete((kind === "thread" ? "ThreadView:" : "ProjectChat:") + id);
});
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
      if (e.kind === "activity" || e.kind === "plan") historyCache.progress(e);
      else historyCache.item(e);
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
  private progress?: Map<string, Progress>;
  private limit: number | undefined = PAGE;
  private timer?: ReturnType<typeof setTimeout>;
  private expansion?: { previous: number | undefined; restore: boolean };
  private git?: Pick<ThreadView, "dirty" | "delivery">;

  verified = $state(false);
  private kind: "thread" | "project";
  private cached?: T;

  constructor(readonly id: string, private worker: boolean, private scroller: () => HTMLElement | undefined,
              private scope = "", private projectId?: string) {
    this.kind = worker ? "thread" : "project";
    this.cached = historyCache.get<T>(this.kind, id, scope);
    if (this.cached && "thread" in this.cached && projectId && this.cached.thread.project_id !== projectId) {
      historyCache.drop(this.kind, id);
      this.cached = undefined;
    }
    if (this.cached) {
      this.limit = historyCache.windowSize(this.kind, id);
      this.view = this.preview(this.cached);
      this.syncLive(this.cached);
    }
  }

  // Keep unverified actions out of the component tree, including generic row fallbacks.
  private preview(v: T): T {
    const actions = v.items.some(i => i.kind === "approval" || i.kind === "denied");
    return { ...v, decisions: [], items: actions ? v.items.filter(i => i.kind !== "approval" && i.kind !== "denied") : v.items };
  }

  private syncLive(v: ProjectChat | ThreadView) {
    const ids = "thread" in v ? [v.thread.id] : [v.coordinator?.id, v.reviewer?.id];
    this.live = Object.fromEntries(ids.flatMap(id => id && streams.has(id) ? [[id, streams.get(id)!]] : []));
  }

  start() {
    const stop = observe(e => this.event(e));
    const forget = onForget(removal => {
      if (removal && !(removal.kind === this.kind && removal.id === this.id) &&
          !(removal.kind === "project" && removal.id === this.projectId)) return;
      this.active = false;
      this.view = null;
      this.cached = undefined;
      this.live = {};
      this.verified = false;
      clearTimeout(this.timer);
    });
    const decisions = onEvent<{ decision: Decision }>("decision", e => {
      if (this.worker ? e.decision.thread_id === this.id : e.decision.project_id === this.id) {
        this.verified = false;
        this.request++;
        this.schedule();
      }
    });
    void this.refresh();
    return () => {
      this.active = false;
      clearTimeout(this.timer);
      stop();
      forget();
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
    if ((e.kind === "item" || e.kind === "item_updated") && e.item.thread_id !== id) return;
    if (e.kind === "activity" || e.kind === "plan") {
      const patch = e.kind === "plan" ? { plan: e.plan } : { last_activity: e.text };
      // A cold read or seat replacement may still be establishing membership.
      // Only publish progress against a matching thread in a validated view.
      if (this.progress) this.progress.set(id, { ...this.progress.get(id), ...patch });
      if (v) this.view = withProgress(v, id, patch);
      return;
    }
    if (v && "coordinator" in v && v.coordinator?.id !== id && v.reviewer?.id !== id) return;
    if (!v && e.kind === "delta") return;
    if (e.kind === "delta") {
      this.live[id] = streams.get(id) ?? (this.live[id] ?? "") + e.text;
      return;
    }
    if (ended(e)) delete this.live[id];
    if ((e.kind === "item" || e.kind === "item_updated") && e.item.kind === "approval" && !this.worker) {
      this.verified = false;
    }
    if (this.loading && (v || this.worker)) this.request++;
    if (v && "coordinator" in v && (e.kind === "item" || e.kind === "item_updated")) {
      const snapshot = historyCache.get<T>(this.kind, this.id, this.scope);
      if (snapshot && this.limit === PAGE) this.view = this.verified ? snapshot : this.preview(snapshot);
    }
    // Keep the first visible row when new items arrive while reading older history.
    if (e.kind === "item" && this.limit && v && !v.items.some(i => i.id === e.item.id) &&
        (this.limit > PAGE || this.worker)) this.limit++;
    if (this.worker && e.kind === "status") void this.metadata();
    if (e.kind === "item" || e.kind === "item_updated") this.cached = undefined;
    if (v && "thread" in v && (e.kind === "item" || e.kind === "item_updated")) {
      const items = v.items.slice();
      const index = items.findIndex(i => i.id === e.item.id);
      if (index >= 0) items[index] = e.item;
      else if (e.kind === "item") items.push(e.item);
      this.view = { ...v, items };
      // Don't let an in-flight snapshot undo this event. Retry the expanded window.
      if (!this.loading) return;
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
    this.cached = undefined;
    const previous = this.expansion ? this.expansion.previous : this.limit;
    this.expansion = { previous, restore: !all };
    this.limit = all ? undefined : (previous ?? 0) + PAGE;
    return this.refresh();
  }

  async refresh() {
    if (!this.active) return;
    const request = ++this.request;
    // Rust persists progress before emitting it. Only events received after this
    // read began need to override its snapshot, including on a cold mount.
    const progress = this.progress = new Map<string, Progress>();
    this.loading = true;
    this.error = "";
    try {
      const cached = this.limit === historyCache.windowSize(this.kind, this.id) ? this.cached : undefined;
      const args: [string, number | undefined, string?] = [this.id, this.limit];
      if (cached?.revision) args.push(cached.revision);
      const response = this.worker ? await api.threadGet(...args) : await api.projectChat(...args);
      if (!this.active || request !== this.request) return;
      const seats = "thread" in response ? [response.thread] : [response.coordinator, response.reviewer];
      const project = this.worker ? this.projectId : this.id;
      if (("thread" in response && response.thread.id !== this.id) ||
          (project && seats.some(t => t && t.project_id !== project)) ||
          response.items.some(i => !seats.some(t => t?.id === i.thread_id))) {
        throw new Error("Mismatched timeline");
      }
      if (response.unchanged && (!cached || response.revision !== cached.revision)) throw new Error("Invalid timeline revision");
      let v = response.unchanged && cached
        ? { ...response, items: cached.items, has_older: cached.has_older, unchanged: false }
        : response;
      for (const seat of seats) {
        const patch = seat && progress.get(seat.id);
        if (seat && patch) v = withProgress(v, seat.id, patch);
      }
      const restore = this.expansion?.restore ? anchor(this.scroller()) : undefined;
      this.expansion = undefined;
      this.syncLive(v);
      this.verified = true;
      this.cached = undefined;
      if (this.limit && this.limit <= MAX_WINDOW) historyCache.put(this.id, v, this.scope, this.limit);
      else {
        const prior = historyCache.get<T>(this.kind, this.id, this.scope);
        if (!prior || prior.items.at(-1)?.id !== v.items.at(-1)?.id) {
          historyCache.put(this.id, { ...v, revision: "", items: v.items.slice(-PAGE), has_older: v.has_older || v.items.length > PAGE }, this.scope);
        }
      }
      this.view = { ...v, ...this.git } as T;
      if (this.worker && !this.gitRequest) void this.metadata();
      if (restore) {
        await tick();
        restore();
      }
    } catch (e) {
      if (this.active && request === this.request) {
        const expansion = this.expansion;
        if (expansion) {
          this.limit = expansion.previous;
          this.expansion = undefined;
        }
        if ((this.verified || (expansion && this.view)) && !/no (thread|project) with id|mismatched|invalid timeline/i.test(String(e))) {
          this.error = String(e);
          return;
        }
        historyCache.drop(this.kind, this.id);
        this.view = null;
        this.verified = false;
        this.cached = undefined;
        this.error = String(e);
      }
    } finally {
      if (this.active && request === this.request) {
        this.progress = undefined;
        this.loading = false;
      }
    }
  }
}
