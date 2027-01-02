// Projects, threads and workers, with live updates from running workers.
import { webSessionOf } from "./webSession";
import { api, type Chat, onEvent, type Decision, type FileInfo, type Item, type Project, type ProjectChat, type Thread, type ThreadEvent, type ThreadView, type WebSession, type WorkerRow, remoteState } from "./api.svelte";
import { streamEntries, clearStream, idleSnapshot, observeThreads, pauseStream, processSnapshot, streamText, streamVersion } from "./timeline.svelte";
import { ReplyRecovery } from "./replyRecovery";
import { endsReply, OpeningThread } from "./openingThread";
import { untrack } from "svelte";
import { app } from "./state.svelte";
import { Flash } from "./flash.svelte";
import { forgetStudio } from "./design/enabled.svelte";
import { isCodexHistory, isSavedHistory } from "./codexHistory";
import { matchesRun } from "./historyCache";

/** A worker's latest activity, or the newest run (`generation`) whose activity is over. `request` is the last read
    begun when it came in: only a read begun after that can already know it. */
type Activity = { event: Extract<ThreadEvent, { kind: "delta" | "activity" }>; request: number; shown: boolean };
/** A request for the worker list. `done` also settles when a newer list is shown first, which `release` reports. */
type WorkerRead = { started: number; cancel: AbortController; done: Promise<void>; release: () => void };
type Ended = { generation: number; request: number; shown: boolean };

/** How often worker events may refresh the list. */
const REFRESH_MS = 300;
/** Applied activity is confirmed by a full read within this time, which also picks up changes that send no event. */
const CONFIRM_MS = 3000;
/** After a failed read the next one waits 1, 2, 4 and then 8 seconds each time, whatever events come in. */
const RETRY_MS = 1000, RETRY_MAX_MS = 8000;
/** A read without an answer for this long is asked again, and each further one waits this much longer. On a connection
    that is known to be slow it is twice the time of the last reply. */
const READ_WAIT_MS = 5000;
/** The oldest read is given up after this many such waits. Each time makes the wait twice as long, so that a reply
    gets through however long it takes. */
const GIVE_UP_WAITS = 12;
/** The longest such wait. A reply that arrives only after a phone slept for hours says nothing about the connection. */
const READ_WAIT_MAX_MS = 600_000;
/** Reads on the way at once, whoever asked and whatever happens to the connection. A read counts until its request
    has really ended. A browser has six connections to Remote: one carries the events, and one stays free for the
    chat being opened. */
const MAX_READS = 4;

function turnFinished(status: Thread["status"]) {
  return status === "idle" || status === "failed" || status === "usage_limit";
}

/** Waits before asking again for a worker list that failed after a Remote gap. Then it's the next event's turn. */
const CONFIRM_RETRY = [1_000, 3_000, 10_000, 30_000];

class ProjectStore {
  // These API snapshots are replaced wholesale. Deep proxies for every row
  // and history item add dependencies on each navigation.
  list = $state.raw<Project[]>([]);
  threads = $state.raw<Record<string, Thread[]>>({});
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

  // Sidebar reads may share a request. Explicit reloads after creating a
  // group must supersede any read started before the mutation.
  private groupsPending = new Map<string, Promise<Chat[]>>();

  async loadGroupChats(projectId: string, ifMissing = false) {
    if (ifMissing && (this.groupChats[projectId] || this.groupsPending.has(projectId))) return;
    const request = api.projectGroupChats(projectId);
    this.groupsPending.set(projectId, request);
    try {
      const chats = await request;
      if (this.groupsPending.get(projectId) === request) this.groupChats[projectId] = chats;
    } catch {
      // A later visit can retry.
    } finally {
      if (this.groupsPending.get(projectId) === request) this.groupsPending.delete(projectId);
    }
  }
  workers = $state.raw<WorkerRow[]>([]);
  /** Threads archived from the Orchestration page: left out of thread lists, still found by id. */
  archived = $state.raw<Set<string>>(new Set());
  /** Reviewer thread id → the worker it reviews. */
  reviewOf = $state.raw<Map<string, string>>(new Map());
  /** A project's threads for lists, without archived ones. */
  listed(projectId: string): Thread[] {
    return (this.threads[projectId] ?? []).filter((t) => !this.archived.has(t.id));
  }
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
  chat = $state.raw<ProjectChat | null>(null);
  chatProject = $state<string | null>(null);
  /** Streaming text per seat thread. */
  chatLive = $state<Record<string, string>>({});
  openDecisions = $state<Decision[]>([]);
  private started = false;
  private chatTimer: number | null = null;

  async init() {
    if (this.started) return;
    this.started = true;
    observeThreads((e, prior) => this.onEvent(e, prior));
    await onEvent<{ stream: boolean }>("remote-lost", ({ stream }) => {
      this.workersGap(stream);
      // While the stream stays open, every decision still arrives as an event.
      if (stream) this.decisionsGap();
    });
    await onEvent("remote-reachable", () => this.recoverWorkers());
    await onEvent("remote-reconnected", () => {
      // Events were missed. Nothing else asks for the workers or the decisions again.
      this.decisionsGap();
      this.workersGap(false);
      this.recoverWorkers();
      // Bind the gap to the visit and the message visible at reconnect.
      // A later delta may already belong to a different reply.
      const view = this.view;
      const worker = view?.thread.id ?? this.opening?.id;
      if (worker) {
        this.workerRecovery.add(streamVersion(worker)?.messageId);
        if (view) this.recoverWorker(view);
      }
      if (this.chatReading && !this.chat) {
        for (const [id, partial] of streamEntries()) {
          if (partial.messageId) this.seatQueue(id).add(partial.messageId);
        }
      }
      for (const seat of [this.chat?.coordinator, this.chat?.reviewer]) {
        if (!seat) continue;
        this.seatQueue(seat.id).add(streamVersion(seat.id)?.messageId);
        this.recoverSeat(seat.id);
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
    const before = this.workerRequest;
    try {
      const list = await api.projectsList(), have = new Set(list.map((p) => p.id));
      for (const p of this.list) if (!have.has(p.id)) forgetStudio(p.id);
      this.list = list;
      for (const p of this.list) void this.loadParked(p.id);
      // While the stream is down, the workers are asked for when it reopens.
      if (this.streamDown && this.workersApplied) return;
      // A request sent since this refresh began covers it too, unless it failed.
      if (this.workerRequest > before) {
        const open = this.newestOpen();
        if (open) return await open;
        if (this.workersApplied > before && !this.workersStale) return;
      }
      await this.loadWorkers();
    } catch (e) {
      this.error = String(e);
    }
  }

  private workerRequest = 0;
  private workersApplied = 0;
  // Reads under way, by request number. Oldest first.
  private workerReads = new Map<number, WorkerRead>();
  private readWait = READ_WAIT_MS;
  private latestRead: Promise<void> = Promise.resolve();
  // Asked for while too many reads were under way. One read answers them all.
  private queuedRead: Promise<void> | null = null;
  private startQueuedRead: (() => void) | null = null;
  // When the list must be read, and after a failure the earliest time it may.
  private readDue = Infinity;
  private retryAt = 0;
  private readFailures = 0;
  // The latest activity per thread, oldest first, until a read that began
  // after it arrives. Until then an older reply may still come in.
  private activity = new Map<string, Activity>();
  // The same for activity that is over. Kept apart, so that what a new run
  // reports can't bring back the old run's activity from an older reply.
  private ended = new Map<string, Ended>();
  private refreshTimer: number | null = null;
  private refreshAt = Infinity;
  /** Counts the lists read. Activity changes `workers` without confirming the rest of it. */
  workersRead = $state(0);

  /** Read every worker, in a read that begins after this call. */
  loadWorkers(): Promise<void> {
    return this.workerReads.size < MAX_READS ? this.startRead() : this.queueRead();
  }

  private startRead(): Promise<void> {
    const request = ++this.workerRequest;
    // A newer list that is shown first ends the wait for this one.
    let release!: () => void;
    const covered = new Promise<void>((resolve) => (release = resolve));
    const read: WorkerRead = { started: performance.now(), cancel: new AbortController(), release, done: covered };
    this.workerReads.set(request, read);
    // Rust saves a change before it sends the event, so this read covers
    // everything received until now. If it fails, it is due again.
    this.readDue = this.confirmDue = Infinity;
    read.done = this.latestRead = Promise.race([this.readWorkers(request, read), covered]);
    this.planRefresh();
    return read.done;
  }

  private queueRead() {
    return this.queuedRead ??= new Promise<void>((resolve) => { this.startQueuedRead = () => resolve(this.startRead()); });
  }

  private async readWorkers(request: number, { started, cancel }: WorkerRead): Promise<void> {
    // Superseded: a newer list is already shown, or the connection broke since
    // and the list may name workers that have changed. Failures count the same.
    const old = () => request < this.workersApplied || request <= this.gapAfter;
    try {
      const workers = await api.workersList(cancel.signal);
      this.readFailures = this.retryAt = 0;
      this.readWait = Math.min(Math.max(READ_WAIT_MS, 2 * (performance.now() - started)), READ_WAIT_MAX_MS);
      // While the stream is down, keep the rows already marked Unknown. The list
      // requested when it reopens replaces them.
      if (old() || (this.streamDown && this.workersApplied)) return;
      this.workersApplied = request;
      if (!this.streamDown) {
        this.workersStale = false;
        this.retries = 0;
        this.confirmDue = Infinity;
      }
      for (const [id, a] of this.activity) if (a.request < request) this.activity.delete(id);
      for (const [id, a] of this.ended) if (a.request < request) this.ended.delete(id);
      // What came in after this read began may already be on screen.
      this.showWorkers(this.withActivity(workers, [...this.ended], [...this.activity.values()]));
      this.workersRead++;
      this.reviewOf = new Map(workers.flatMap((w) => (w.review_of ? [[w.thread.id, w.review_of] as const] : [])));
      this.archived = new Set(workers.filter((w) => w.archived).map((w) => w.thread.id));
      // Nothing older can add to this.
      for (const [older, read] of this.workerReads) if (older < request) {
        read.release();
        read.cancel.abort();
      }
    } catch (e) {
      if (old()) return;
      // Given up. Whoever asked gets the answer of a read begun since, or of one that takes this place.
      if (cancel.signal.aborted) return request < this.workerRequest ? this.latestRead : this.queueRead();
      // This device is no longer paired, and asking again can't change that.
      // Only a read that works after all, or a reconnect, ends this wait.
      if (/isn.t paired/.test(String(e))) this.retryAt = Infinity;
      // A read begun since covers this one, and is asked again itself if it fails.
      else if (request === this.workerRequest) {
        const now = performance.now(), failed = this.readFailures++;
        const wait = Math.min(RETRY_MS * 2 ** failed, RETRY_MAX_MS);
        // After a gap `confirmLater` asks again, and the first event needn't wait for that.
        this.retryAt = this.workersStale && !failed ? 0 : now + wait;
        if (!this.workersStale) this.readDue = now;
      }
      throw e;
    } finally {
      this.workerReads.delete(request);
      const start = this.workerReads.size < MAX_READS ? this.startQueuedRead : null;
      if (start) this.queuedRead = this.startQueuedRead = null;
      start?.();
      this.confirmLater();
      this.planRefresh();
      this.recoverDecisions();
    }
  }

  /** Reads that can still show something new and haven't been given up. Oldest first. */
  private openReads() {
    return [...this.workerReads].flatMap(([request, read]) => request > this.workersApplied && !read.cancel.signal.aborted ? [read] : []);
  }

  private giveUpAt(read: { started: number }) {
    return read.started + this.readWait * GIVE_UP_WAITS;
  }

  private giveUp(read: { cancel: AbortController }) {
    this.readWait = Math.min(this.readWait * 2, READ_WAIT_MAX_MS);
    read.cancel.abort();
  }

  private showWorkers(workers: WorkerRow[]) {
    this.workers = workers;
    const by: Record<string, Thread[]> = {};
    for (const w of workers) (by[w.thread.project_id] ??= []).push(w.thread);
    this.threads = by;
  }

  /** Remote only: the workers on screen are from before a gap in the connection. */
  workersStale = $state(false);
  /** The last request sent before that gap. Its answer may be just as old, so it is dropped. */
  private gapAfter = 0;
  /** Until the stream reopens even a new list can miss what follows it. */
  private streamDown = false;
  private retries = 0;
  /** When to ask again for the list that ends the gap. */
  private confirmDue = Infinity;

  private workersGap(down: boolean) {
    this.gapAfter = this.workerRequest;
    this.workersStale = true;
    this.streamDown = down;
    this.confirmDue = Infinity;
    // Their answers would be dropped, so they give up their places.
    for (const read of this.workerReads.values()) read.cancel.abort();
  }

  /** Remote shows a list that no gap has outdated. */
  get workersCurrent(): boolean {
    return !this.workersStale && this.workersApplied > 0;
  }

  /** The newest request, while it is open or queued and was sent after the last gap. */
  private newestOpen() {
    return this.queuedRead ?? (this.workerRequest > this.gapAfter ? this.workerReads.get(this.workerRequest)?.done : undefined);
  }

  /** The request that is expected to end the current gap. */
  private confirming() {
    return this.workersStale ? this.newestOpen() : undefined;
  }

  /** The current workers, from the newest request if it is still on its way. */
  confirmWorkers(): Promise<void> {
    return this.newestOpen() ?? this.loadWorkers();
  }

  /** The connection is back: ask once for everyone who shows workers. */
  private recoverWorkers() {
    if (!this.workersStale || this.streamDown || this.confirming()) return;
    this.retries = this.retryAt = this.readFailures = 0;
    this.loadWorkers().catch(() => {});
  }

  // Ask again a few times after a failure, never on a schedule.
  private confirmLater() {
    if (!this.workersStale || this.streamDown || this.confirming() || this.confirmDue !== Infinity) return;
    if (this.retries < CONFIRM_RETRY.length) this.confirmDue = performance.now() + CONFIRM_RETRY[this.retries++];
  }

  /** Remote only: the open decisions are from before a gap in the connection. One of them may be closed by now. */
  decisionsStale = $state(false);
  /** Decisions no longer open. After a gap an open chat still lists them, and it does not read its history again. */
  decisionsClosed = $state.raw(new Set<string>());
  private decisionRequest = 0;
  private decisionsApplied = 0;
  /** The last request sent before that gap. Its answer may be just as old. */
  private decisionGap = 0;
  private decisionTimer: number | null = null;
  private decisionRetries = 0;
  private decisionsAsking = false;

  private decisionsGap() {
    this.decisionGap = this.decisionRequest;
    this.decisionsStale = true;
    // A lost stream asks when it reopens.
    if (this.decisionTimer !== null) window.clearTimeout(this.decisionTimer);
    this.decisionTimer = null;
    this.decisionRetries = 0;
    this.decisionsAsking = false;
  }

  async loadDecisions() {
    const request = ++this.decisionRequest;
    try {
      const decisions = await api.decisionsOpen();
      if (request < this.decisionsApplied || request <= this.decisionGap) return;
      this.decisionsApplied = request;
      const open = new Set(decisions.map(d => d.id));
      this.decisionsClosed = new Set([...this.decisionsClosed, ...this.openDecisions.map(d => d.id)].filter(id => !open.has(id)));
      this.openDecisions = decisions;
      if (!this.streamDown) this.decisionsStale = false;
    } catch {}
  }

  // Follows the worker list. Asked beside it, an answer here would count as a restored
  // connection when only that list failed, and ask for the workers again at once.
  private recoverDecisions() {
    if (!this.decisionsStale || this.streamDown || remoteState.offline || this.confirming()) return;
    if (this.decisionsAsking || this.decisionTimer !== null) return;
    void this.confirmDecisions();
  }

  // Ask again a few times after a failure, never on a schedule.
  private async confirmDecisions() {
    this.decisionTimer = null;
    const gap = this.decisionGap;
    this.decisionsAsking = true;
    await this.loadDecisions();
    if (gap !== this.decisionGap) return;
    this.decisionsAsking = false;
    if (this.decisionsStale && this.decisionRetries < CONFIRM_RETRY.length)
      this.decisionTimer = window.setTimeout(() => {
        this.decisionTimer = null;
        if (this.decisionsStale) void this.confirmDecisions();
      }, CONFIRM_RETRY[this.decisionRetries++]);
  }

  // Only navigation invalidates a read. Activity during a slow read queues
  // one follow-up without preventing the current snapshot from publishing.
  private chatVisit = 0;
  private chatReading = false;
  private chatDirty = false;
  // Only retain streaming text, never whole histories. Events may arrive
  // before the initial snapshot identifies the two seat threads.
  private changedWhileOpening = new Set<string>();
  private seatTransitions = new Map<string, Extract<ThreadEvent, { kind: "status" }>>();
  private seatAnswers = new Map<string, Item>();
  private workerRecovery = new ReplyRecovery();
  private seatRecovery = new Map<string, ReplyRecovery>();

  private seatQueue(id: string) {
    let queue = this.seatRecovery.get(id);
    if (!queue) this.seatRecovery.set(id, queue = new ReplyRecovery());
    return queue;
  }

  private clearStream(id: string) {
    clearStream(id);
    delete this.chatLive[id];
    if (this.view?.thread.id === id) this.live = "";
  }

  private pauseStream(id: string) {
    pauseStream(id);
    const text = streamText(id) ?? "";
    if (this.view?.thread.id === id) this.live = text;
    if (this.chatLive[id] !== undefined) this.chatLive[id] = text;
  }
  async openChat(projectId: string | null) {
    // A send can finish after its component was destroyed. Don't let its
    // refresh take ownership of a different route or subscribe the mount effect.
    if (projectId && !untrack(() => {
      const route = app.view;
      return route.kind === "project" && route.section === "chat" && route.id === projectId;
    })) return;
    if (this.chatTimer !== null) window.clearTimeout(this.chatTimer);
    this.chatTimer = null;
    if (untrack(() => this.chatProject) !== projectId) {
      this.chatVisit++;
      this.chatReading = false;
      this.chatDirty = false;
      this.chatProject = projectId;
      this.chat = null;
      this.chatLive = {};
      this.changedWhileOpening.clear();
      this.seatAnswers.clear();
      this.seatRecovery.clear();
    }
    if (!projectId) return;
    if (this.chatReading) {
      this.chatDirty = true;
      return;
    }
    const visit = this.chatVisit;
    const changed = processSnapshot();
    const reconcile = idleSnapshot();
    this.seatTransitions.clear();
    this.seatAnswers.clear();
    this.chatReading = true;
    try {
      const chat = await api.projectChat(projectId);
      if (visit !== this.chatVisit) return;
      for (const item of this.seatAnswers.values()) {
        if ((item.thread_id === chat.coordinator?.id || item.thread_id === chat.reviewer?.id) && !chat.items.some(i => i.id === item.id))
          this.insertAnswer(chat.items, item);
      }
      const live: Record<string, string> = {};
      for (const seat of [chat.coordinator, chat.reviewer]) {
        if (!seat) continue;
        const running = changed(seat.id);
        if (running !== undefined) {
          if (seat === chat.coordinator) chat.coordinator_running = running;
          else chat.reviewer_running = running;
        }
        const attached = seat === chat.coordinator ? chat.coordinator_running : chat.reviewer_running;
        const message = streamVersion(seat.id)?.messageId;
        if (!attached || (message && chat.items.some(item => item.id === message))) this.clearStream(seat.id);
        else if (turnFinished(seat.status)) reconcile(seat.id);
        // Reconcile against the original snapshot before overlaying events.
        const transition = this.seatTransitions.get(seat.id);
        if (transition) {
          seat.status = transition.status;
          seat.error = transition.error ?? null;
        } else if (seat.status === "waiting_for_you") this.pauseStream(seat.id);
        const text = streamText(seat.id);
        if (text) live[seat.id] = text;
        if (this.changedWhileOpening.has(seat.id)) this.scheduleChat();
      }
      this.chat = chat;
      this.chatLive = live;
      for (const id of this.seatRecovery.keys()) {
        if (id === chat.coordinator?.id || id === chat.reviewer?.id) this.recoverSeat(id);
        else this.seatRecovery.delete(id);
      }
      this.changedWhileOpening.clear();
    } catch (e) {
      if (visit === this.chatVisit) this.error = String(e);
    } finally {
      if (visit === this.chatVisit) {
        this.seatAnswers.clear();
        this.chatReading = false;
        if (this.chatDirty) {
          this.chatDirty = false;
          this.scheduleChat();
        }
      }
    }
  }

  private scheduleChat() {
    if (!this.chatProject || this.chatTimer !== null) return;
    if (this.chatReading) {
      this.chatDirty = true;
      return;
    }
    this.chatTimer = window.setTimeout(() => {
      this.chatTimer = null;
      if (this.chatProject) void this.openChat(this.chatProject);
    }, 150);
  }

  async loadFiles(projectId: string) {
    this.files[projectId] = await api.filesList(projectId);
  }

  private opening: OpeningThread | null = null;
  private itemPositions = new Map<string, number>();
  private headerRequest = 0;
  private runningRequest = 0;
  private monitorRevision = 0;
  private activityRevision = 0;
  private planRevision = 0;
  private prRevision = 0;
  private threadVisit = 0;

  mountThread(id: string) {
    void this.openThread(id);
    const visit = this.threadVisit;
    return () => {
      // A late teardown must not close a newer visit, even to the same ID.
      if (visit === this.threadVisit) void this.openThread(null);
    };
  }
  async openThread(id: string | null) {
    ++this.threadVisit;
    this.workerRecovery = new ReplyRecovery();
    ++this.headerRequest;
    ++this.runningRequest;
    this.opening = null;
    this.itemPositions.clear();
    this.live = "";
    this.view = null;
    if (!id) return;
    const opening = new OpeningThread(id);
    const reconcile = idleSnapshot();
    this.opening = opening;
    try {
      const view = await api.threadGet(id);
      if (this.opening !== opening) return;
      const finished = turnFinished(view.thread.status);
      this.itemPositions = opening.merge(view);
      this.view = view;
      // A reconnect can miss the final assistant item and process exit.
      // Use the merged result so a newer registration wins over a stale read.
      const message = streamVersion(id)?.messageId;
      if (view.running === false || (message && this.itemPositions.has(message))) this.clearStream(id);
      else if (finished) reconcile(id);
      else if (view.thread.status === "waiting_for_you") this.pauseStream(id);
      this.live = streamText(id) ?? "";
      if (opening.needsLivenessCheck) void this.refreshLiveness(this.view);
      const started = this.recoverWorker(this.view, opening.needsLivenessCheck);
      if (!started && opening.needsWorktreeCheck) void this.refreshHeader(this.view, "worktree");
    } catch (e) {
      if (this.opening === opening) this.error = String(e);
    } finally {
      if (this.opening === opening) this.opening = null;
    }
  }

  private applyRunning(view: ThreadView, request: number, running: boolean) {
    if (this.view !== view || request !== this.runningRequest) return;
    view.running = running;
    if (!running) this.clearStream(view.thread.id);
  }

  private async refreshLiveness(view: ThreadView) {
    const request = ++this.runningRequest;
    try {
      const running = await api.threadRunning(view.thread.id);
      this.applyRunning(view, request, running);
    } catch (e) {
      if (this.view === view && request === this.runningRequest) this.error = String(e);
    }
  }

  private recoverWorker(view: ThreadView, worktreeOnly = false) {
    const queue = this.workerRecovery;
    let started = false;
    void queue.drain(() => this.workerRecovery === queue && this.view === view,
      id => this.itemPositions.has(id), (ids, revision) => {
        started = true;
        const scope = worktreeOnly || queue.revision !== revision ? "worktree" : "header";
        return this.refreshHeader(view, scope, 0, ids);
      });
    return started;
  }

  private async refreshHeader(view: ThreadView, scope: "worktree" | "header" | "confirm" | "delivery", retries = 2, missing?: string[]) {
    // A PR push changes Git metadata only. It cannot supersede a pending
    // status read or cancel confirmation of a missed completion.
    const request = scope === "delivery" ? this.headerRequest : ++this.headerRequest;
    const running = scope === "worktree" || scope === "delivery" ? null : ++this.runningRequest;
    const monitor = this.monitorRevision;
    const activity = this.activityRevision;
    const plan = this.planRevision;
    const pr = this.prRevision;
    const reconcile = idleSnapshot();
    const before = streamVersion(view.thread.id);
    const messages = missing ?? (running !== null && before?.messageId ? [before.messageId] : []);
    const message = messages.length === 1 ? messages[0] : messages;
    try {
      const id = view.thread.id;
      const fresh = messages.length ? await api.threadGet(id, 0, message) : await api.threadGet(id, 0);
      if (this.view !== view) return;
      // A newer header supersedes metadata, but cannot replace a missing row.
      for (const answer of fresh.items) {
        if (answer.thread_id !== id || answer.kind !== "assistant" || !messages.includes(answer.id)) continue;
        if (!this.itemPositions.has(answer.id)) {
          const index = this.insertAnswer(view.items, answer);
          for (let i = index; i < view.items.length; ++i) this.itemPositions.set(view.items[i].id, i);
        }
        if (streamVersion(id)?.messageId === answer.id) this.clearStream(id);
      }
      if (request !== this.headerRequest) return;
      // An exit supersedes liveness, but the worktree check still matters
      // for the removal prompt. A new registration supersedes both reads.
      if (pr === this.prRevision) {
        view.dirty = fresh.dirty;
        view.delivery = fresh.delivery;
      }
      // Opening already merged the events and may have a newer registry
      // probe pending. Its Git follow-up must not replace either result.
      if (running === null) return;
      const current = view.thread;
      const latest = running === this.runningRequest;
      const partial = streamVersion(current.id);
      if (messages.length && partial && (!partial.messageId || !messages.includes(partial.messageId))) return;
      const sameFinished = turnFinished(fresh.thread.status) && before?.messageId && partial?.messageId === before.messageId;
      const newerText = partial !== undefined && partial !== before && !sameFinished;
      if (latest && turnFinished(fresh.thread.status)) {
        // A retry belongs to the same turn. Don't keep slicing off its
        // earlier deltas if another one arrives during confirmation.
        if (scope !== "confirm" || !newerText) reconcile(current.id);
        this.live = streamText(current.id) ?? "";
        // The delta might precede or follow the backend's idle snapshot.
        // Bound Git metadata reads per status. If still ambiguous after
        // two confirmations, keep the live reply until the next event.
        if (newerText && retries > 0) window.setTimeout(() => {
          if (this.view === view && request === this.headerRequest && running === this.runningRequest)
            void this.refreshHeader(view, "confirm", retries - 1);
        }, 150);
      }
      if (!newerText) this.applyRunning(view, running, fresh.running);
      const acceptStatus = latest && !newerText && ["starting", "working", "waiting_for_you"].includes(current.status);
      if (acceptStatus && fresh.thread.status === "waiting_for_you") this.pauseStream(current.id);
      view.thread = {
        ...fresh.thread,
        pr_url: pr === this.prRevision ? fresh.thread.pr_url : current.pr_url,
        status: acceptStatus ? fresh.thread.status : current.status,
        error: acceptStatus ? fresh.thread.error : current.error,
        cloud_monitor: monitor === this.monitorRevision ? fresh.thread.cloud_monitor : current.cloud_monitor,
        cloud_status: monitor === this.monitorRevision ? fresh.thread.cloud_status : current.cloud_status,
        session_id: monitor === this.monitorRevision ? fresh.thread.session_id : current.session_id,
        last_activity: activity === this.activityRevision ? fresh.thread.last_activity : current.last_activity,
        plan: plan === this.planRevision ? fresh.thread.plan : current.plan,
      };
    } catch (e) {
      if (this.view === view && request === this.headerRequest) this.error = String(e);
    }
  }

  private insertAnswer(items: Item[], answer: Item) {
    let index = items.length;
    while (index && items[index - 1].created_at > answer.created_at) --index;
    items.splice(index, 0, answer);
    return index;
  }

  private publishSeatAnswer(answer: Item) {
    if (this.chatReading) this.seatAnswers.set(answer.id, answer);
    const chat = this.chat;
    if (!chat || chat.items.some(i => i.id === answer.id)) return;
    const items = chat.items.slice();
    this.insertAnswer(items, answer);
    this.chat = { ...chat, items };
  }

  private recoverSeat(id: string) {
    const queue = this.seatQueue(id);
    const current = () => this.seatRecovery.get(id) === queue;
    void queue.drain(current, key => !!this.chat?.items.some(item => item.id === key), async (ids, revision) => {
      try {
        const fresh = await api.threadGet(id, 0, ids.length === 1 ? ids[0] : ids);
        if (!current() || !this.chat) return;
        const role = this.chat.coordinator?.id === id ? "coordinator" : "reviewer";
        const seat = this.chat[role];
        if (seat?.id !== id) return;
        const answers = fresh.items.filter(i => ids.includes(i.id) && i.thread_id === id && i.kind === "assistant");
        for (const answer of answers) this.publishSeatAnswer(answer);
        const partial = streamVersion(id);
        const saved = partial && answers.some(i => i.id === partial.messageId);
        if (saved) this.clearStream(id);
        // A later failure may have already cleared the newer stream. Its
        // status still wins over a delayed recovery of an earlier answer.
        if (queue.revision !== revision) return;
        if (partial && (!partial.messageId || !ids.includes(partial.messageId))) return;
        if (partial && !saved && (!fresh.running || turnFinished(fresh.thread.status))) this.clearStream(id);
        const updated = turnFinished(seat.status) ? seat : { ...seat, status: fresh.thread.status, error: fresh.thread.error };
        this.chat = { ...this.chat, [role]: updated,
          [role + "_running"]: fresh.running };
      } catch (e) {
        if (current()) this.error = String(e);
      }
    });
  }

  private onEvent(e: ThreadEvent, prior: ReturnType<typeof streamVersion>) {
    const id = e.thread_id;
    if (e.kind === "cloud_monitor" || e.kind === "status" || e.kind === "activity" || e.kind === "process" || e.kind === "pr") this.workerEvent(e);
    let missing: string | undefined;
    const c = this.chat;
    const seat = c?.coordinator?.id === id || c?.reviewer?.id === id;
    if (e.kind === "process" || e.kind === "status" ||
        (e.kind === "delta" && (!prior || e.message_id !== prior.messageId))) {
      const terminal = e.kind === "status" && endsReply(e) ? e : undefined;
      const queue = this.opening?.id === id || this.view?.thread.id === id
        ? this.workerRecovery : this.seatRecovery.get(id);
      if (queue && !queue.advance(terminal)) return;
    }
    if (e.kind === "process") {
      // A new generation also ends the previous stream when its exit was missed.
      this.clearStream(id);
      // Registry changes carry all the liveness data. No history read needed.
      if (c?.coordinator?.id === id) this.chat = { ...c, coordinator_running: e.running };
      else if (c?.reviewer?.id === id) this.chat = { ...c, reviewer_running: e.running };
    } else if (e.kind === "delta") {
      if (seat) this.chatLive[id] = streamText(id) ?? "";
    } else if (e.kind === "item" || e.kind === "item_updated" || e.kind === "status") {
      if (endsReply(e)) {
        // A delayed completion may be for an earlier message in this turn.
        const partial = prior;
        const stale = e.kind === "item" ? partial?.messageId && partial.messageId !== e.item.id :
          e.kind === "status" && e.turn_id && partial?.turnId && partial.turnId !== e.turn_id;
        if (stale && e.kind === "status") return;
        if (!stale) {
          if (e.kind === "status") missing = partial?.messageId;
          this.clearStream(id);
        }
      } else if (e.kind === "status") {
        if (seat && !streamText(id)) delete this.chatLive[id];
        if (this.view?.thread.id === id) this.live = streamText(id) ?? "";
      }
      if (this.chatReading && e.kind === "status") this.seatTransitions.set(id, e);
      // While the first chat read is pending the seat IDs are still unknown.
      // Merge answers once identified instead of scheduling a second history.
      if ((seat || (!c && this.chatReading)) && e.kind === "item" && e.item.kind === "assistant") {
        this.publishSeatAnswer(e.item);
      } else if (e.kind === "status" && endsReply(e) && (missing || e.turn_id || turnFinished(e.status))) {
        if (seat) {
          const role = c.coordinator?.id === id ? "coordinator" : "reviewer";
          this.chat = { ...c, [role]: { ...c[role], status: e.status, error: e.error ?? null } };
          if (missing) {
            this.seatQueue(id).complete(missing);
            this.recoverSeat(id);
          }
        } else if (!c && this.chatReading && missing) this.seatQueue(id).complete(missing);
      } else if (seat) this.scheduleChat();
      else if (!c && this.chatProject && e.kind !== "status") this.changedWhileOpening.add(id);
    }
    if (missing && this.opening?.id === id) this.workerRecovery.complete(missing);
    this.opening?.record(e);
    const v = this.view;
    if (!v || v.thread.id !== e.thread_id) return;
    switch (e.kind) {
      case "pr":
        ++this.prRevision;
        v.thread.pr_url = e.url;
        if (!v.thread.cloud) void this.refreshHeader(v, "delivery");
        break;
      case "process":
        ++this.runningRequest;
        if (e.running) ++this.headerRequest;
        v.running = e.running;
        break;
      case "item":
        // The snapshot may already contain this reply before its event arrives.
        if (!this.itemPositions.has(e.item.id)) {
          this.itemPositions.set(e.item.id, v.items.length);
          v.items.push(e.item);
        }
        break;
      case "item_updated": {
        const i = this.itemPositions.get(e.item.id);
        if (i !== undefined) v.items[i] = e.item;
        break;
      }
      case "status":
        v.thread.status = e.status;
        v.thread.error = e.error ?? null;
        if (e.cloud_status !== undefined) v.thread.cloud_status = e.cloud_status;
        if (missing) {
          ++this.headerRequest;
          ++this.runningRequest;
          this.workerRecovery.complete(missing);
          this.recoverWorker(v);
        } else void this.refreshHeader(v, "header");
        break;
      case "delta":
        this.live = streamText(id) ?? "";
        break;
      case "cloud_monitor":
        this.monitorRevision++;
        v.thread.cloud_monitor = e.monitor;
        v.thread.cloud_status = e.cloud_status;
        v.thread.session_id = e.session_id;
        break;
      case "activity":
        this.activityRevision++;
        v.thread.last_activity = e.text;
        break;
      case "plan":
        this.planRevision++;
        v.thread.plan = e.plan;
        break;
    }
  }

  private workerEvent(e: ThreadEvent) {
    this.readDue = Math.min(this.readDue, performance.now() + REFRESH_MS + (e.kind === "activity" && !this.workersStale ? CONFIRM_MS : 0));
    if (!e.thread_kind || e.thread_kind === "worker") {
      this.endActivity(e);
      if (e.kind === "activity") {
        this.activity.delete(e.thread_id);
        this.activity.set(e.thread_id, { event: e, request: this.workerRequest, shown: false });
      }
    }
    this.refreshWithin(REFRESH_MS);
  }

  /** A turn's end clears its activity, and an event of a run means that every earlier run is over. */
  private endActivity(e: ThreadEvent) {
    const id = e.thread_id, known = this.ended.get(id)?.generation ?? -1;
    // A requeued worker counts its runs from 0 again, below the one that was refused.
    const over = e.kind === "process" && e.requeued ? Infinity
      : e.kind === "status" && e.status !== "working" && e.status !== "waiting_for_you" ? e.generation ?? Infinity : null;
    const generation = over ?? (e.generation ?? 0) - 1;
    if (over === null && generation <= known) return;
    this.ended.set(id, { generation: Math.max(generation, known), request: this.workerRequest, shown: false });
    if ((this.activity.get(id)?.event.generation ?? -1) <= generation) this.activity.delete(id);
  }

  private refreshWithin(ms: number) {
    const at = performance.now() + ms;
    if (ms === Infinity || (this.refreshTimer !== null && this.refreshAt <= at)) return;
    if (this.refreshTimer !== null) window.clearTimeout(this.refreshTimer);
    this.refreshAt = at;
    this.refreshTimer = window.setTimeout(() => {
      this.refreshTimer = null;
      this.refreshWorkers();
    }, Math.max(0, Math.ceil(ms)));
  }

  /** Show new activity in its rows, and read the list if it is time to. */
  private refreshWorkers() {
    // Rows from before a gap stay as they were until a new list replaces them.
    if (!this.workersStale) {
      const ended = [...this.ended].filter(([, a]) => !a.shown), fresh = [...this.activity.values()].filter((a) => !a.shown);
      if (ended.length || fresh.length) this.showWorkers(this.withActivity(this.workers, ended, fresh));
    }
    if (performance.now() < this.nextRead()) this.planRefresh();
    // A failed read is tried again. Until then the last list stays.
    else if (this.workerReads.size < MAX_READS) void this.startRead().catch(() => {});
    // The next one starts in the place of the oldest, once that has ended.
    else this.giveUp(this.openReads()[0]);
  }

  private planRefresh() {
    this.refreshWithin(this.nextRead() - performance.now());
  }

  /** When the list may next be read. Infinity: nothing to read, or not before a read under way ends. */
  private nextRead(): number {
    // A lost stream asks for the workers when it reopens.
    if ((this.streamDown && this.workersApplied) || this.retryAt === Infinity) return Infinity;
    const open = this.openReads();
    if (this.workerReads.size >= MAX_READS)
      // A read that was given up but hasn't ended yet still has its place.
      return open.length < MAX_READS ? Infinity : Math.max(this.giveUpAt(open[0]), this.retryAt);
    // A phone that changes networks can leave a read without an answer.
    const unanswered = open.length ? open[open.length - 1].started + this.readWait * open.length : Infinity;
    // After a gap the rows say Unknown, so an event asks at once even beside a slow read.
    if (this.workersStale) return Math.min(Math.max(this.readDue, this.retryAt), this.confirmDue, unanswered);
    // Otherwise another read behind a slow one only makes both slower, so wait for it.
    return Math.max(open.length ? unanswered : this.readDue, this.retryAt);
  }

  /** Workers report activity on every step, and it changes only these two fields. */
  private withActivity(workers: WorkerRow[], ended: [string, Ended][], activity: Activity[]): WorkerRow[] {
    if (!ended.length && !activity.length) return workers;
    const rows = new Map(workers.map((w, i) => [w.thread.id, i]));
    const next = workers.slice();
    // Used only to sort. Counting on from the newest keeps the order of the
    // events without comparing this device's clock with the computer's.
    let newest = Math.max(0, ...workers.map((w) => w.thread.updated_at ?? 0));
    const set = (i: number, last_activity: string | null) => {
      next[i] = { ...next[i], thread: { ...next[i].thread, last_activity, updated_at: ++newest } };
    };
    for (const [id, a] of ended) {
      a.shown = true;
      const i = rows.get(id);
      if (i !== undefined && next[i].thread.last_activity && (next[i].thread.generation ?? 0) <= a.generation) set(i, null);
    }
    for (const a of activity) {
      a.shown = true;
      const i = rows.get(a.event.thread_id);
      if (i !== undefined && matchesRun(next[i].thread, a.event)) set(i, a.event.text);
      // A worker or run this list doesn't have yet, and no read has begun since.
      else if (a.request === this.workerRequest) this.readDue = 0;
    }
    return next;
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
  cloud_pending: { label: "Web session · Council can't see it", dot: "unknown" },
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

const webInfo: Record<WebSession["state"], { label: string; dot: string }> = {
  starting: { label: "Starting", dot: "unknown" },
  working: { label: "Working", dot: "work" },
  asked: { label: "Waiting for an answer", dot: "warn" },
  messaged: { label: "Hasn't read its last message yet", dot: "unknown" },
  quiet: { label: "Gone quiet", dot: "warn" },
  stopped: { label: "Stopped", dot: "warn" },
  finished: { label: "Turn finished", dot: "ok" },
  unread: statusInfo.cloud_pending,
};

// A local restart, CLI probe or busy rejection cannot advance provider progress.
function observed(at: number | null | undefined, now: number): at is number {
  return at != null && Number.isSafeInteger(at) && at > 0 && at <= now;
}

export function cloudTime(at: number | null | undefined, now: number): string | null {
  return observed(at, now) ? new Date(at).toLocaleString() : null;
}

export function cloudProgressAge(t: Thread, now: number): string {
  const at = t.cloud_monitor?.last_activity;
  if (!observed(at, now)) return "Last Codex progress unknown";
  const minutes = Math.floor((now - at) / 60_000);
  return minutes ? `Last Codex progress ${minutes} min ago` : "Codex progress less than a minute ago";
}

export function cloudListDetail(t: Thread, now: number): string {
  const age = cloudProgressAge(t, now);
  const busy = !isCodexHistory(t) && cloudTime(t.cloud_monitor?.last_busy, now);
  return busy ? `${age} · Busy confirmed ${busy}` : age;
}

export function workerStatus(t: Thread, now = Date.now()) {
  if (isSavedHistory(t)) return { label: "Saved history", dot: "unknown" };
  if (!t.cloud || t.backend !== "codex") return webSessionOf(t) ? webInfo[webSessionOf(t)!.state] : statusInfo[t.status];
  const monitor = t.cloud_monitor;
  const provider = t.cloud_status;
  const stale = monitor?.state === "stale" || provider?.provider_status === "stale";
  // Restoring an observer registers a local process, even for a completed turn.
  if (monitor?.passive && ["starting", "working", "idle"].includes(t.status)) {
    return stale
      ? { label: "Local monitor only · Stale · status unknown", dot: "warn" }
      : { label: "Local monitor only · Cloud status unknown", dot: "unknown" };
  }
  if (t.status !== "working") return statusInfo[t.status];
  if (stale) return { label: "Stale · status unknown", dot: "warn" };
  // Older snapshots have neither field. Never downgrade an explicit unknown
  // verdict or a detached stream to that legacy check.
  const legacy = provider === undefined && monitor?.stream_generation === undefined;
  switch (monitor?.state) {
    case "live": {
      const confirmed = provider?.connectivity === "confirmed" && provider.provider_status === "live" &&
        monitor.stream_generation != null && monitor.stream_generation === t.generation;
      if ((legacy || confirmed) && monitor.disconnected === false && observed(monitor.last_event, now)) {
        return { label: "Live stream", dot: "work" };
      }
      break;
    }
    case "connecting": return { label: "Connecting", dot: "unknown" };
    case "busy":
      if ((legacy || provider?.provider_status === "busy_at_last_attempt") && observed(monitor.last_busy, now)) {
        return { label: "Busy at last attempt", dot: "warn" };
      }
      break;
    case "completed": return statusInfo.idle;
  }
  return { label: "Cloud status unknown", dot: "unknown" };
}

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
