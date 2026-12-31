import { workerUpdate } from "./workerUpdates";
import { ImageDraft } from "./images.svelte";
import { ReplyRecovery } from "./replyRecovery";
import { tick } from "svelte";
import { endsReply, OpeningThread } from "./openingThread";
import { projects } from "./projects.svelte";
import { api, onEvent, type Decision, type Item, type ProjectChat, type ThreadEvent, type ThreadView } from "./api.svelte";

import { historyCache, onForget, PAGE, MAX_WINDOW, withProgress, matchesRun, seatFor, progressPatch, restartPatch, type Progress } from "./historyCache";
export { PAGE };

// Keep unsent work in memory across keyed mounts, including uploads still in flight.
class Draft extends ImageDraft {
  constructor(private key: string, readonly projectId?: string) { super(); }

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
type Stream = {
  generation?: number; account_id?: string | null; project_id?: string;
  text: string; turn: symbol; turnId?: string; messageId?: string; phase?: { paused: boolean };
};
const streams = new Map<string, Stream>();
export const streamEntries = () => streams.entries();
export const streamVersion = (id: string) => streams.get(id);
// A pause after a new working boundary protects only that turn's text.
export function pauseStream(id: string) {
  const current = streams.get(id);
  if (!current || current.phase?.paused) return;
  streams.set(id, { ...current, phase: { paused: true } });
}
// An idle read can retire only the prefix it started with. A pause or
// restart protects the whole reply, even when the text is identical.
export function idleSnapshot() {
  const before = new Map(streams);
  return (id: string) => {
    const prior = before.get(id);
    const current = streams.get(id);
    if (!prior || current?.turn !== prior.turn) return;
    if (prior.messageId && current.messageId === prior.messageId) {
      streams.delete(id);
      return;
    }
    if (current.phase !== prior.phase) return;
    const text = current.text.slice(prior.text.length);
    if (text) streams.set(id, { ...current, text, turn: Symbol() });
    else streams.delete(id);
  };
}
type Pending = { generation?: number; account?: string | null; patch: Progress; refresh: boolean; status?: ThreadEvent };
// Filter process events before they can clear a newer stream or patch any
// observer. A snapshot only needs overrides that arrived during its read.
const processes = new Map<string, { generation: number; running: boolean; revision: number }>();
let processRevision = 0;
export function processSnapshot() {
  const start = processRevision;
  return (id: string) => {
    const event = processes.get(id);
    return event && event.revision > start ? event.running : undefined;
  };
}
function forgetDraft(key: string) {
  drafts.get(key)?.forgetImages();
  drafts.delete(key);
}
onForget(removal => {
  if (!removal) {
    processes.clear();
    for (const draft of drafts.values()) draft.forgetImages();
    drafts.clear();
    streams.clear();
    return;
  }
  const { kind, id } = removal;
  if (kind === "thread") {
    streams.delete(id);
    processes.delete(id);
  }
  if (kind === "project") {
    for (const [key, s] of streams) if (s.project_id === id) streams.delete(key);
    for (const thread of removal.threads ?? []) {
      forgetDraft("ThreadView:" + thread);
      streams.delete(thread);
    }
    for (const [key, draft] of drafts) if (draft.projectId === id) forgetDraft(key);
  }
  if (kind === "chat") {
    forgetDraft("ask:" + id);
    for (const key of drafts.keys()) {
      if (key === "group:" + id || key.startsWith("group:" + id + ":")) forgetDraft(key);
    }
  } else forgetDraft((kind === "thread" ? "ThreadView:" : "ProjectChat:") + id);
});
type Observer = (e: ThreadEvent, prior?: Stream) => void;
const observers = new Set<Observer>();
let listening = false;
export function streamText(id: string) {
  return streams.get(id)?.text;
}

export function clearStream(id: string) {
  streams.delete(id);
}

export function observeThreads(cb: Observer) {
  observers.add(cb);
  if (!listening) {
    listening = true;
    void onEvent<ThreadEvent>("thread-event", e => {
      // A cloud launch Codex refused went back to the queue as a fresh, never-run launch
      // (generation 0). Forget the dead run so the next one's events are not taken as stale.
      if (e.kind === "process" && e.requeued) {
        processes.delete(e.thread_id);
        clearStream(e.thread_id);
      }
      const last = processes.get(e.thread_id);
      if (last && e.generation !== undefined && e.generation < last.generation) return;
      if (e.kind === "process") {
        if (last && e.generation === last.generation && (!last.running || e.running)) return;
        processes.set(e.thread_id, { ...e, revision: ++processRevision });
        clearStream(e.thread_id);
      }
      const prior = streams.get(e.thread_id);
      if (prior && (e.generation ?? -1) < (prior.generation ?? -1) && e.generation !== undefined) return;
      if (e.kind === "delta") {
        const same = prior && prior.generation === e.generation && (!e.turn_id || prior.turnId === e.turn_id) &&
          (!e.message_id || !prior.messageId || prior.messageId === e.message_id) ? prior : undefined;
        streams.set(e.thread_id, { generation: e.generation, account_id: e.account_id, project_id: e.project_id,
          text: (same?.text ?? "") + e.text, turn: same?.turn ?? Symbol(), phase: same?.phase,
          turnId: e.turn_id ?? same?.turnId, messageId: e.message_id ?? same?.messageId });
      } else if (endsReply(e)) {
        if (e.kind === "status" && prior?.turnId && e.turn_id && prior.turnId !== e.turn_id) return;
        if (e.kind !== "item" || !prior?.messageId || e.item.id === prior.messageId) streams.delete(e.thread_id);
      } else if (prior && e.kind === "status") {
        const paused = e.status === "waiting_for_you";
        const changed = e.turn_id ? prior.turnId !== e.turn_id : !paused && !prior.turnId && !prior.phase;
        if (changed || prior.generation !== e.generation) streams.set(e.thread_id, {
          generation: e.generation, account_id: e.account_id, project_id: e.project_id,
          turn: Symbol(), turnId: e.turn_id, text: "", phase: { paused },
        });
        else if (prior.phase?.paused !== paused) streams.set(e.thread_id, { ...prior, phase: { paused } });
      }
      if (e.kind === "cloud_monitor" || e.kind === "activity" || e.kind === "plan" || e.kind === "status") historyCache.progress(e);
      else historyCache.item(e);
      for (const notify of observers) notify(e, prior);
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
  private opening?: OpeningThread;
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
  // A failed or rate-limited turn may still have an attached CLI. Do not
  // offer Resume from a provisional snapshot while checking the registry.
  runningKnown = $state(false);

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
      return t && s?.text && s.generation === t.generation && (s.account_id === undefined || s.account_id === t.account_id) && (!s.project_id || s.project_id === t.project_id) ? [[t.id, s.text]] : [];
    }));
  }

  start() {
    const stop = observeThreads((e, prior) => this.event(e, prior));
    const reconnect = onEvent("remote-reconnected", () => {
      if (!this.active) return;
      for (const [id, stream] of streams) {
        if (!stream.messageId || (this.worker ? id !== this.id : stream.project_id && stream.project_id !== this.id)) continue;
        if (this.view && !seatFor(this.view, id) && !this.loading) continue;
        this.queue(id, stream).add(stream.messageId);
        this.recover(id);
      }
    });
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
      void reconnect?.then(unsubscribe => unsubscribe());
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

  event(e: ThreadEvent, prior?: Stream) {
    if (!this.active) return;
    const v = this.view;
    const id = e.thread_id;
    if (this.worker && id !== this.id) return;
    if ((e.kind === "item" || e.kind === "item_updated") && e.item.thread_id !== id) return;
    const project = this.worker ? this.projectId : this.id;
    if (project && e.project_id && e.project_id !== project) return;
    if (!this.worker && e.thread_kind === "worker") return;
    const seat = v && seatFor(v, id);
    if (e.kind === "pr") {
      if (v && "thread" in v) this.view = { ...v, thread: { ...v.thread, pr_url: e.url } };
      this.opening?.record(e);
      if (v && "thread" in v && !v.thread.cloud && !this.opening) void this.metadata();
      return;
    }
    if (e.kind === "process" && e.requeued) {
      // A refused cloud launch went back to the queue and restarts at generation 0, below the
      // seat's dead run. Drop that run's state and load the worker afresh.
      this.recovery.delete(id);
      delete this.live[id];
      this.opening?.record(e);
      this.schedule();
      return;
    }
    const patch = progressPatch(e);
    const newer = seat && (e.generation ?? -1) > (seat.generation ?? -1);
    if (seat && !newer && !matchesRun(seat, e)) return;
    const terminal = e.kind === "status" && endsReply(e);
    if (e.kind === "process" || newer) this.recovery.delete(id);
    if (terminal && prior?.messageId) this.queue(id, prior).complete(prior.messageId);
    const recovery = this.recovery.get(id);
    if (recovery && (e.kind === "status" || (e.kind === "delta" && prior?.messageId !== e.message_id)) &&
        !recovery.queue.advance(terminal ? e : undefined)) return;
    this.opening?.record(e);
    if (e.kind === "process") {
      this.runningKnown = true;
      delete this.live[id];
      if (this.worker && e.running) {
        // A replacement invalidates the previous worktree probe. An exit
        // still needs its result for the removal prompt.
        this.gitReady = false;
        this.git = undefined;
        void this.metadata();
      }
      if (v && "thread" in v) this.view = { ...v, running: e.running };
      else if (v?.coordinator?.id === id) this.view = { ...v, coordinator_running: e.running };
      else if (v?.reviewer?.id === id) this.view = { ...v, reviewer_running: e.running };
      return;
    }

    if (newer) {
      this.verified = false;
      this.schedule();
    }
    // OpeningThread already replays worker rows with update-before-create
    // ordering. Only carry their approval invalidations through this queue.
    if (this.loading && (e.kind === "item" || e.kind === "item_updated") &&
        (!this.worker || e.item.kind === "approval" || e.item.kind === "denied")) {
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
      if (!this.worker && (!patch || (e.kind === "status" && !recovery))) pending.refresh = true;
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
        if (endsReply(e)) delete this.live[id];
        else if (this.live[id] && !streamText(id)) delete this.live[id];
        if (endsReply(e) && prior?.messageId) {
          this.recover(id);
          return;
        }
        if (this.opening) return;
        if (this.worker) void this.metadata();
        if (!this.loading && !(e.turn_id && (e.status === "idle" || (terminal && recovery)))) this.schedule();
      }
      return;
    }
    if (e.kind === "delta") {
      const stream = streams.get(id);
      this.live[id] = stream && stream.generation === e.generation ? stream.text : (this.live[id] ?? "") + e.text;
      return;
    }
    if (endsReply(e) && !streams.has(id)) delete this.live[id];
    if ((e.kind === "item" || e.kind === "item_updated") && ["approval", "denied"].includes(e.item.kind)) {
      this.verified = false;
      this.cached = undefined;
      this.schedule();
    }
    // Grow an expanded window with new rows. In project chat, also grow a
    // full first page before a routine push can evict the focused notice or
    // its preceding reply. The ordinary scheduled read fills the larger page.
    if (e.kind === "item" && this.limit && v && !v.items.some(i => i.id === e.item.id) &&
        (this.limit > PAGE || this.worker || (v.items.length >= PAGE && "coordinator" in v &&
          workerUpdate(e.item, v.coordinator?.id)))) this.limit++;
    if (v && "coordinator" in v && (e.kind === "item" || e.kind === "item_updated")) {
      const snapshot = historyCache.get<T>(this.kind, this.id, this.scope);
      if (snapshot && this.limit === PAGE) this.view = this.verified ? { ...snapshot, decisions: v.decisions } : this.preview(snapshot);
      // Expanded or evicted windows cannot be replaced by the cached tail.
      // Publish the final item in the same flush as clearing its stream.
      if (e.kind === "item" && e.item.kind === "assistant" && this.view &&
          !this.view.items.some(i => i.id === e.item.id)) {
        this.view = { ...this.view, revision: "", items: [...this.view.items, e.item] };
      }
    }
    if (e.kind === "item" || e.kind === "item_updated") this.cached = undefined;
    if (v && "thread" in v && (e.kind === "item" || e.kind === "item_updated")) {
      const items = v.items.slice();
      const index = items.findIndex(i => i.id === e.item.id);
      if (index >= 0 && e.kind === "item") return;
      if (index >= 0) items[index] = e.item;
      else if (e.kind === "item") items.push(e.item);
      this.view = { ...v, items };
      return;
    }
    if (this.opening || (e.kind === "item" && e.item.kind === "assistant" && this.verified &&
        this.view?.items.some(i => i.id === e.item.id))) return;
    this.schedule();
  }

  // A terminal event or brief disconnect can overtake the persisted item.
  // Recover just that row, even if a later reply is already streaming.
  private recovery = new Map<string, { stream: Pick<Stream, "generation" | "account_id" | "project_id">; queue: ReplyRecovery }>();

  private queue(id: string, stream: Stream) {
    let entry = this.recovery.get(id);
    if (!entry || entry.stream.generation !== stream.generation || entry.stream.account_id !== stream.account_id) {
      const { generation, account_id, project_id } = stream;
      this.recovery.set(id, entry = { stream: { generation, account_id, project_id }, queue: new ReplyRecovery() });
    }
    return entry.queue;
  }

  private recover(id: string) {
    if (this.loading && this.progress) return;
    const entry = this.recovery.get(id);
    if (!entry) return;
    const { stream, queue } = entry;
    const current = () => {
      const seat = this.view && seatFor(this.view, id);
      return this.active && this.recovery.get(id) === entry && !!seat &&
        stream.generation === seat.generation && (stream.account_id === undefined || stream.account_id === seat.account_id) &&
        (!stream.project_id || stream.project_id === seat.project_id);
    };
    void queue.drain(current, key => !!this.view?.items.some(i => i.id === key && i.thread_id === id), async ids => {
      try {
        const fresh = await api.threadGet(id, 0, ids.length === 1 ? ids[0] : ids);
        const v = this.view;
        const seat = v && seatFor(v, id);
        if (!current() || !v || !seat || fresh.thread.id !== id || fresh.thread.generation !== seat.generation ||
            fresh.thread.account_id !== seat.account_id || fresh.thread.project_id !== seat.project_id) return;
        const answers = fresh.items.filter(i => ids.includes(i.id) && i.thread_id === id && i.kind === "assistant");
        const live = streams.get(id)?.messageId;
        if (live && ids.includes(live) && (answers.some(i => i.id === live) || !fresh.running ||
            ["failed", "idle", "usage_limit"].includes(fresh.thread.status))) {
          clearStream(id);
          delete this.live[id];
        }
        const items = v.items.slice();
        for (const answer of answers) {
          if (items.some(i => i.id === answer.id)) continue;
          historyCache.item({ kind: "item", thread_id: id, generation: seat.generation, item: answer });
          const index = items.findIndex(i => i.created_at > answer.created_at);
          items.splice(index < 0 ? items.length : index, 0, answer);
        }
        if (items.length === v.items.length) return;
        this.cached = undefined;
        this.view = { ...v, items, revision: "" };
        if (this.loading) this.schedule();
      } catch (error) {
        if (current()) this.error = String(error);
      }
    });
  }

  private async checkRunning(request: number) {
    const changed = processSnapshot();
    const current = () => this.active && this.request === request && changed(this.id) === undefined;
    try {
      const running = await api.threadRunning(this.id);
      if (current() && this.view) {
        if (!running) {
          clearStream(this.id);
          delete this.live[this.id];
        }
        this.view = { ...this.view, running };
        this.runningKnown = true;
      }
    } catch (e) {
      if (current()) this.error = String(e);
    }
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
    const changed = processSnapshot();
    const opening = this.opening = this.worker ? new OpeningThread(this.id) : undefined;
    const reconcile = idleSnapshot();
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
      if (opening && "thread" in v) {
        // Never mutate a retained page or validate new rows with its old revision.
        v = { ...v, thread: { ...v.thread }, items: v.items.slice() };
        opening.merge(v);
        if (opening.changedItems) v.revision = "";
      } else if ("coordinator" in v) {
        if (v.coordinator) v.coordinator_running = changed(v.coordinator.id) ?? v.coordinator_running;
        if (v.reviewer) v.reviewer_running = changed(v.reviewer.id) ?? v.reviewer_running;
      }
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
          if (this.worker) continue;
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
      // On reconnect, a missed process exit must not leave ghost replies.
      for (const seat of seats) {
        if (!seat) continue;
        const stream = streams.get(seat.id);
        if (!stream || stream.generation !== seat.generation) continue;
        const running = "thread" in v ? v.running :
          v.coordinator?.id === seat.id ? v.coordinator_running : v.reviewer_running;
        const persisted = stream.messageId && v.items.some(i => i.id === stream.messageId && i.thread_id === seat.id);
        if (running === false || persisted) clearStream(seat.id);
        else if (["idle", "failed", "usage_limit"].includes(seat.status)) reconcile(seat.id);
        else if (seat.status === "waiting_for_you" && seatFor(v, seat.id)?.status === "waiting_for_you")
          pauseStream(seat.id);
      }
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
      this.view = { ...(safe ? v : this.preview(v as T)), ...this.git } as T;
      this.runningKnown = !opening?.needsLivenessCheck;
      if (this.worker && ((!this.gitReady && !this.gitPending) || opening?.needsWorktreeCheck)) void this.metadata();
      if (opening?.needsLivenessCheck) void this.checkRunning(request);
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
        this.loading = false;
        this.opening = undefined;
        this.progress = undefined;
        for (const id of this.recovery.keys()) {
          if (this.view && seatFor(this.view, id)) this.recover(id);
          else this.recovery.delete(id);
        }
        this.changes.clear();
        if (this.followup) this.schedule();
      }
    }
  }
}
