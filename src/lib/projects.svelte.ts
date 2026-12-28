// Projects, threads and workers, with live updates from running workers.
import { api, type Chat, onEvent, type Decision, type FileInfo, type Item, type Project, type ProjectChat, type Thread, type ThreadEvent, type ThreadView, type WorkerRow, remoteState } from "./api.svelte";
import { streamEntries, clearStream, idleSnapshot, observeThreads, pauseStream, processSnapshot, streamText, streamVersion } from "./timeline.svelte";
import { ReplyRecovery } from "./replyRecovery";
import { endsReply, OpeningThread } from "./openingThread";
import { untrack } from "svelte";
import { app } from "./state.svelte";
import { Flash } from "./flash.svelte";
import { forgetStudio } from "./design/enabled.svelte";
import { isCodexHistory, isSavedHistory } from "./codexHistory";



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
  private refreshTimer: number | null = null;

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
  /** Requests still waiting for an answer. */
  private workersPending = new Map<number, { done: Promise<void>; release: () => void }>();

  loadWorkers(): Promise<void> {
    const request = ++this.workerRequest;
    // This answer also covers every event so far, and any retry still to come.
    if (this.refreshTimer !== null) window.clearTimeout(this.refreshTimer);
    this.refreshTimer = null;
    this.cancelRetry();
    // A newer list that is shown first ends the wait for this one.
    let release!: () => void;
    const covered = new Promise<void>(resolve => (release = resolve));
    const done = Promise.race([this.readWorkers(request), covered]).finally(() => {
      this.workersPending.delete(request);
      this.retryWorkers();
      this.recoverDecisions();
    });
    this.workersPending.set(request, { done, release });
    return done;
  }

  private async readWorkers(request: number) {
    // Superseded: a newer list is already shown, or the connection broke since
    // and the list may name workers that have changed. Failures count the same.
    const old = () => request < this.workersApplied || request <= this.gapAfter;
    let workers: WorkerRow[];
    try {
      workers = await api.workersList();
    } catch (e) {
      if (old()) return;
      throw e;
    }
    // While the stream is down, keep the rows already marked Unknown. The list
    // requested when it reopens replaces them.
    if (old() || (this.streamDown && this.workersApplied)) return;
    this.workersApplied = request;
    this.workers = workers;
    if (!this.streamDown) {
      this.workersStale = false;
      this.retries = 0;
      this.cancelRetry();
    }
    for (const [older, { release }] of this.workersPending) if (older < request) release();
    const by: Record<string, Thread[]> = {};
    for (const w of this.workers) (by[w.thread.project_id] ??= []).push(w.thread);
    this.threads = by;
    this.reviewOf = new Map(this.workers.flatMap((w) => (w.review_of ? [[w.thread.id, w.review_of] as const] : [])));
    this.archived = new Set(this.workers.filter((w) => w.archived).map((w) => w.thread.id));
  }

  /** Remote only: the workers on screen are from before a gap in the connection. */
  workersStale = $state(false);
  /** The last request sent before that gap. Its answer may be just as old, so it is dropped. */
  private gapAfter = 0;
  /** Until the stream reopens even a new list can miss what follows it. */
  private streamDown = false;
  private retries = 0;
  private retryTimer: number | null = null;

  private workersGap(down: boolean) {
    this.gapAfter = this.workerRequest;
    this.workersStale = true;
    this.streamDown = down;
    this.cancelRetry();
  }

  /** Remote shows a list that no gap has outdated. */
  get workersCurrent(): boolean {
    return !this.workersStale && this.workersApplied > 0;
  }

  /** The newest request, while it is open and was sent after the last gap. */
  private newestOpen() {
    return this.workerRequest > this.gapAfter ? this.workersPending.get(this.workerRequest)?.done : undefined;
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
    this.retries = 0;
    this.loadWorkers().catch(() => {});
  }

  // Ask again a few times after a failure, never on a schedule.
  private retryWorkers() {
    if (!this.workersStale || this.streamDown || this.confirming() || this.retryTimer !== null) return;
    if (this.retries < CONFIRM_RETRY.length)
      this.retryTimer = window.setTimeout(() => this.loadWorkers().catch(() => {}), CONFIRM_RETRY[this.retries++]);
  }

  private cancelRetry() {
    if (this.retryTimer !== null) window.clearTimeout(this.retryTimer);
    this.retryTimer = null;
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
    if (e.kind === "cloud_monitor" || e.kind === "status" || e.kind === "activity" || e.kind === "process" || e.kind === "pr") this.scheduleRefresh();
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

  private scheduleRefresh() {
    if (this.refreshTimer !== null) return;
    this.refreshTimer = window.setTimeout(() => {
      this.refreshTimer = null;
      // A lost stream asks for the workers when it reopens.
      if (!this.streamDown) this.loadWorkers().catch(() => {});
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
  cloud_pending: { label: "Web session · progress unknown", dot: "unknown" },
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
  if (!t.cloud || t.backend !== "codex") return statusInfo[t.status];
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
