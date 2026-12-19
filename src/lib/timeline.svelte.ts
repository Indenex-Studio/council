import { tick } from "svelte";
import { projects } from "./projects.svelte";
import { api, onEvent, type Decision, type Item, type ProjectChat, type ThreadEvent, type ThreadView } from "./api.svelte";

import { historyCache, onForget, PAGE, MAX_WINDOW, withProgress, matchesRun, seatFor, progressPatch, restartPatch, type Progress } from "./historyCache";
export { PAGE };

// Keep unsent work in memory across keyed mounts, including uploads still in flight.
class Draft {
  constructor(private key: string, readonly projectId?: string) {}

  // Resolve ownership when the recording starts. A deleted draft must never
  // be recreated or receive text, even if its conversation ID is reused.
  capture(join: (before: string, text: string) => string) {
    return (text: string) => {
      if (drafts.get(this.key) === this) this.text = join(this.text, text);
    };
  }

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
export function draftFor(key: string, projectId?: string) {
  let draft = drafts.get(key);
  if (!draft || (projectId && draft.projectId && draft.projectId !== projectId)) drafts.set(key, draft = new Draft(key, projectId));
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
type Stream = { generation?: number; account_id?: string | null; project_id?: string; text: string };
const streams = new Map<string, Stream>();
type Pending = { generation?: number; account?: string | null; patch: Progress; refresh: boolean; status?: ThreadEvent };
onForget(removal => {
  if (!removal) {
    drafts.clear();
    streams.clear();
    return;
  }
  const { kind, id } = removal;
  if (kind === "thread") streams.delete(id);
  if (kind === "project") {
    for (const [key, s] of streams) if (s.project_id === id) streams.delete(key);
    for (const thread of removal.threads ?? []) {
      drafts.delete("ThreadView:" + thread);
      streams.delete(thread);
    }
    for (const [key, draft] of drafts) if (draft.projectId === id) drafts.delete(key);
  }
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
      const prior = streams.get(e.thread_id);
      if (prior && (e.generation ?? -1) < (prior.generation ?? -1) && e.generation !== undefined) return;
      if (e.kind === "delta") {
        const prefix = prior && prior.generation === e.generation ? prior.text : "";
        streams.set(e.thread_id, { generation: e.generation, account_id: e.account_id, project_id: e.project_id, text: prefix + e.text });
      } else if (ended(e) || (prior && (e.generation ?? -1) > (prior.generation ?? -1))) streams.delete(e.thread_id);
      if (e.kind === "activity" || e.kind === "plan" || e.kind === "status") historyCache.progress(e);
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
  private gitPending = false;
  private progress?: Map<string, Pending>;
  private changes = new Map<string, { event: ThreadEvent; item: Item; append: boolean }>();
  private followup = false;
  private decisionVersion = 0;
  private limit: number | undefined = PAGE;
  private timer?: ReturnType<typeof setTimeout>;
  private expansion?: { previous: number | undefined; restore: boolean };
  private git?: Pick<ThreadView, "dirty" | "delivery">;

  verified = $state(false);

  get canAct() {
    return this.active && this.verified && !!this.view;
  }

  canApprove(item: Item) {
    return this.canAct && item.kind === "approval" && item.status === "open" &&
      !!this.view?.items.includes(item) && seatFor(this.view, item.thread_id)?.status === "waiting_for_you";
  }

  // All timeline mutations converge here, including keyboard and menu actions.
  // Read-only tools and local drafts remain usable during revalidation.
  async mutate<R>(action: () => Promise<R>): Promise<R | undefined> {
    if (!this.canAct) return;
    return projects.run(action);
  }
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
    const seats = "thread" in v ? [v.thread] : [v.coordinator, v.reviewer];
    this.live = Object.fromEntries(seats.flatMap(t => {
      const s = t && streams.get(t.id);
      return t && s && s.generation === t.generation && (s.account_id === undefined || s.account_id === t.account_id) && (!s.project_id || s.project_id === t.project_id) ? [[t.id, s.text]] : [];
    }));
  }

  start() {
    const stop = observe(e => this.event(e));
    const forget = onForget(removal => {
      if (removal && !(removal.kind === this.kind && removal.id === this.id) &&
          !(removal.kind === "project" && (removal.id === this.projectId || (this.worker && removal.threads?.includes(this.id))))) return;
      this.active = false;
      this.view = null;
      this.cached = undefined;
      this.live = {};
      this.verified = false;
      clearTimeout(this.timer);
    });
    const decisions = onEvent<{ decision: Decision }>("decision", e => {
      if (this.worker ? e.decision.thread_id === this.id : e.decision.project_id === this.id) {
        this.decisionVersion++;
        if (this.view) this.view = { ...this.view, decisions: [] };
        this.schedule();
      }
    });
    void this.refresh();
    return () => {
      this.active = false;
      this.verified = false;
      clearTimeout(this.timer);
      stop();
      forget();
      void decisions?.then(unsubscribe => unsubscribe());
    };
  }

  private schedule() {
    if (this.timer || !this.active) return;
    if (this.loading) {
      this.followup = true;
      return;
    }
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
    const project = this.worker ? this.projectId : this.id;
    if (project && e.project_id && e.project_id !== project) return;
    if (!this.worker && e.thread_kind === "worker") return;
    const seat = v && seatFor(v, id);
    const patch = progressPatch(e);
    const newer = seat && (e.generation ?? -1) > (seat.generation ?? -1);
    if (seat && !newer && !matchesRun(seat, e)) return;

    if (newer) {
      this.verified = false;
      this.schedule();
    }
    if (this.loading && (e.kind === "item" || e.kind === "item_updated")) {
      const append = e.kind === "item" || !!this.changes.get(e.item.id)?.append;
      this.changes.set(e.item.id, { event: e, item: e.item, append });
    }
    // Never replace a cold read on speculation. Retain only the latest fields
    // per runner until the response establishes membership and generation.
    if (this.progress && e.kind !== "delta") {
      let pending = this.progress.get(id);
      if (!pending || (e.generation ?? -1) > (pending.generation ?? -1)) {
        pending = { generation: e.generation, account: e.account_id, patch: {}, refresh: false };
        this.progress.set(id, pending);
      }
      if (pending.account !== undefined && e.account_id !== undefined && pending.account !== e.account_id) return;
      if (pending.generation === e.generation && patch) Object.assign(pending.patch, patch);
      if (pending.generation === e.generation && e.kind === "status") pending.status = e;
      if (!patch || e.kind === "status") pending.refresh = true;
    }
    const restart = seat && restartPatch(seat, e);
    if (!v || !seat || (newer && !restart)) {
      if (!this.loading && (newer || (!seat && e.project_id === this.id && e.thread_kind && e.kind === "status"))) this.schedule();
      return;
    }
    if (patch) {
      if (restart) delete this.live[id];
      this.view = withProgress(v, id, restart ? { ...restart, ...patch } : patch);
      if (e.kind === "status") {
        if (ended(e)) delete this.live[id];
        if (this.worker) void this.metadata();
        if (!this.loading) this.schedule();
      }
      return;
    }
    if (e.kind === "delta") {
      const stream = streams.get(id);
      this.live[id] = stream && stream.generation === e.generation ? stream.text : (this.live[id] ?? "") + e.text;
      return;
    }
    if (ended(e)) delete this.live[id];
    if ((e.kind === "item" || e.kind === "item_updated") && ["approval", "denied"].includes(e.item.kind)) {
      this.verified = false;
      this.schedule();
    }
    if (v && "coordinator" in v && (e.kind === "item" || e.kind === "item_updated")) {
      const snapshot = historyCache.get<T>(this.kind, this.id, this.scope);
      if (snapshot && this.limit === PAGE) this.view = this.verified ? { ...snapshot, decisions: v.decisions } : this.preview(snapshot);
    }
    // Keep the first visible row when new items arrive while reading older history.
    if (e.kind === "item" && this.limit && v && !v.items.some(i => i.id === e.item.id) &&
        (this.limit > PAGE || this.worker)) this.limit++;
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
    this.gitPending = true;
    this.gitReady = false;
    try {
      const { thread, dirty, delivery, git_error } = await api.threadGet(this.id, 0);
      if (!this.active || request !== this.gitRequest) return;
      if (thread.id !== this.id || (this.projectId && thread.project_id !== this.projectId)) throw new Error("Mismatched Git metadata");
      if (git_error) throw new Error(git_error);
      if (thread.branch && !thread.cloud && (typeof dirty !== "boolean" || !delivery)) {
        throw new Error("Git metadata unavailable");
      }
      this.git = { dirty, delivery };
      if (this.view) this.view = { ...this.view, ...this.git };
      this.gitReady = true;
    } catch (e) {
      if (this.active && request === this.gitRequest) this.error = String(e);
    } finally {
      if (request === this.gitRequest) this.gitPending = false;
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
    clearTimeout(this.timer);
    this.timer = undefined;
    this.followup = false;
    this.changes.clear();
    const decisions = this.decisionVersion;
    const request = ++this.request;
    // Rust persists progress before emitting it. Only events received after this
    // read began need to override its snapshot, including on a cold mount.
    const progress = this.progress = new Map<string, Pending>();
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
      let safe = true;
      if (decisions !== this.decisionVersion) v = { ...v, decisions: [] };
      for (const seat of seats) {
        const pending = seat && progress.get(seat.id);
        if (!seat || !pending) continue;
        if ((pending.generation ?? -1) > (seat.generation ?? -1)) safe = false;
        if (pending.account !== undefined && pending.account !== seat.account_id) {
          if ((pending.generation ?? -1) > (seat.generation ?? -1)) this.schedule();
          continue;
        }
        const restart = pending.status && restartPatch(seat, pending.status);
        if (restart) v = withProgress(v, seat.id, { ...restart, ...pending.patch });
        else if (pending.generation === seat.generation && Object.keys(pending.patch).length) v = withProgress(v, seat.id, pending.patch);
        if ((pending.generation ?? -1) > (seat.generation ?? -1) ||
            (pending.refresh && (pending.generation === undefined || pending.generation === seat.generation))) this.schedule();
      }
      for (const [id, pending] of progress) {
        if (pending.status?.project_id === this.id && pending.status.thread_kind && !seatFor(v, id)) this.schedule();
      }
      // Replay matching commits once, without repeatedly cancelling the IPC.
      // Approval controls require a read started after the last transition.
      if (this.changes.size) {
        const rows = new Map(v.items.map(i => [i.id, i]));
        const shared = new Set(v.items.map(i => i.data?.chat).filter(Boolean));
        for (const { event, item, append } of this.changes.values()) {
          const seat = seatFor(v, item.thread_id);
          if (!seat || !matchesRun(seat, event)) continue;
          this.schedule();
          if (item.kind === "approval" || item.kind === "denied") safe = false;
          if (!rows.has(item.id) && (!append || (!this.worker && item.data?.chat && shared.has(item.data.chat)))) continue;
          rows.set(item.id, item);
          if (item.data?.chat) shared.add(item.data.chat);
        }
        const items = [...rows.values()];
        if ("coordinator" in v) {
          const id = v.coordinator?.id;
          items.sort((a, b) => a.created_at - b.created_at || Number(a.thread_id !== id) - Number(b.thread_id !== id));
        }
        v = { ...v, items, revision: "" };
      }
      this.changes.clear();
      const restore = this.expansion?.restore ? anchor(this.scroller()) : undefined;
      this.expansion = undefined;
      this.syncLive(v);
      this.verified = safe;
      this.cached = undefined;
      if (this.limit && this.limit <= MAX_WINDOW) historyCache.put(this.id, v, this.scope, this.limit);
      else {
        const prior = historyCache.get<T>(this.kind, this.id, this.scope);
        if (!prior || prior.items.at(-1)?.id !== v.items.at(-1)?.id) {
          historyCache.put(this.id, { ...v, revision: "", items: v.items.slice(-PAGE), has_older: v.has_older || v.items.length > PAGE }, this.scope);
        }
      }
      this.view = safe ? { ...v, ...this.git } as T : this.preview(v as T);
      if (this.worker && !this.gitReady && !this.gitPending) void this.metadata();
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
        if (this.view && !/no (thread|project) with id|mismatched|invalid timeline|not paired|isn.t paired|forbidden|unauthorized/i.test(String(e))) {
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
        this.changes.clear();
        if (this.followup) this.schedule();
      }
    }
  }
}
