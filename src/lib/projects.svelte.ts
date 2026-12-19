// Projects, threads and workers, with live updates from running workers.
import { api, type Chat, onEvent, type Decision, type FileInfo, type Item, type Project, type ProjectChat, type Thread, type ThreadEvent, type ThreadView, type WorkerRow } from "./api.svelte";
import { ReplyRecovery } from "./replyRecovery";
import { endsReply, OpeningThread } from "./openingThread";
import { untrack } from "svelte";
import { app } from "./state.svelte";
import { Flash } from "./flash.svelte";

// The backend identifies a turn across approval pauses. The local buffer
// also distinguishes replies within that turn and supports older remotes.
type PartialReply = {
  text: string;
  buffer: symbol;
  turnId?: string;
  messageId?: string;
  phase?: { paused: boolean };
};

function turnFinished(status: Thread["status"]) {
  return status === "idle" || status === "failed" || status === "usage_limit";
}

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
    await onEvent<ThreadEvent>("thread-event", (e) => this.onEvent(e));
    await onEvent("remote-reconnected", () => {
      // Bind the gap to the visit and the message visible at reconnect.
      // A later delta may already belong to a different reply.
      const view = this.view;
      const worker = view?.thread.id ?? this.opening?.id;
      if (worker) {
        this.workerRecovery.add(this.streams.get(worker)?.messageId);
        if (view) this.recoverWorker(view);
      }
      if (this.chatReading && !this.chat) {
        for (const [id, partial] of this.streams) {
          if (partial.messageId) this.seatQueue(id).add(partial.messageId);
        }
      }
      for (const seat of [this.chat?.coordinator, this.chat?.reviewer]) {
        if (!seat) continue;
        this.seatQueue(seat.id).add(this.streams.get(seat.id)?.messageId);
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
    try {
      this.list = await api.projectsList();
      for (const p of this.list) void this.loadParked(p.id);
      await this.loadWorkers();
    } catch (e) {
      this.error = String(e);
    }
  }

  private workerRequest = 0;
  private workersApplied = 0;
  async loadWorkers() {
    const request = ++this.workerRequest;
    const workers = await api.workersList();
    // Apply in order even when sustained activity outpaces the transport.
    if (request < this.workersApplied) return;
    this.workersApplied = request;
    this.workers = workers;
    const by: Record<string, Thread[]> = {};
    for (const w of this.workers) (by[w.thread.project_id] ??= []).push(w.thread);
    this.threads = by;
  }

  async loadDecisions() {
    try {
      this.openDecisions = await api.decisionsOpen();
    } catch {}
  }

  // Only navigation invalidates a read. Activity during a slow read queues
  // one follow-up without preventing the current snapshot from publishing.
  private chatVisit = 0;
  private chatReading = false;
  private chatDirty = false;
  // Only retain streaming text, never whole histories. Events may arrive
  // before the initial snapshot identifies the two seat threads.
  private streams = new Map<string, PartialReply>();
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
    this.streams.delete(id);
    delete this.chatLive[id];
    if (this.view?.thread.id === id) this.live = "";
  }

  // A process may stay alive after a missed completion. A terminal snapshot
  // retires the prefix present when the read began, never a newer turn.
  private reconcileFinished(id: string, before: PartialReply | undefined) {
    const current = this.streams.get(id);
    if (!before || current?.buffer !== before.buffer) return;
    // A suffix with the very same reserved ID is part of the finished
    // message. Only legacy streams need the read-time prefix heuristic.
    if (before.messageId && current.messageId === before.messageId) {
      this.clearStream(id);
      return;
    }
    if (current.phase !== before.phase) return;
    const text = current.text.slice(before.text.length);
    if (!text) {
      this.clearStream(id);
      return;
    }
    this.streams.set(id, { ...current, text, buffer: Symbol() });
    if (this.view?.thread.id === id) this.live = text;
    if (this.chatLive[id] !== undefined) this.chatLive[id] = text;
  }

  private pauseStream(id: string) {
    const current = this.streams.get(id);
    if (current && !current.phase?.paused)
      this.streams.set(id, { ...current, phase: { paused: true } });
  }

  private transitionStream(id: string, turnId: string | undefined, paused: boolean) {
    const current = this.streams.get(id);
    // A metadata refresh may repeat working without a turn ID. For legacy
    // events, only the first working after unclassified text is a boundary.
    const changed = turnId ? turnId !== current?.turnId :
      !paused && !current?.turnId && !current?.phase;
    if (!current || changed) {
      if (current) this.clearStream(id);
      this.streams.set(id, { text: "", buffer: Symbol(), turnId, phase: { paused } });
    } else if (current.phase?.paused !== paused) {
      this.streams.set(id, { ...current, phase: { paused } });
    }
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
    const processRevision = this.processRevision;
    // Seat IDs are unknown until the response arrives. Only active replies
    // are tracked, and the immutable values share their text with the cache.
    const before = new Map(this.streams);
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
        const process = this.processes.get(seat.id);
        if (process && process.revision > processRevision) {
          if (seat === chat.coordinator) chat.coordinator_running = process.running;
          else chat.reviewer_running = process.running;
        }
        const running = seat === chat.coordinator ? chat.coordinator_running : chat.reviewer_running;
        const message = this.streams.get(seat.id)?.messageId;
        if (!running || (message && chat.items.some(item => item.id === message))) this.clearStream(seat.id);
        else if (turnFinished(seat.status)) this.reconcileFinished(seat.id, before.get(seat.id));
        // Reconcile against the original snapshot before overlaying events.
        const transition = this.seatTransitions.get(seat.id);
        if (transition) {
          seat.status = transition.status;
          seat.error = transition.error ?? null;
        } else if (seat.status === "waiting_for_you") this.pauseStream(seat.id);
        const text = this.streams.get(seat.id)?.text;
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
  private activityRevision = 0;
  private planRevision = 0;
  private prRevision = 0;
  private processRevision = 0;
  private processes = new Map<string, { generation: number; running: boolean; revision: number }>();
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
    const before = this.streams.get(id);
    this.opening = opening;
    try {
      const view = await api.threadGet(id);
      if (this.opening !== opening) return;
      const finished = turnFinished(view.thread.status);
      this.itemPositions = opening.merge(view);
      this.view = view;
      // A reconnect can miss the final assistant item and process exit.
      // Use the merged result so a newer registration wins over a stale read.
      const message = this.streams.get(id)?.messageId;
      if (view.running === false || (message && this.itemPositions.has(message))) this.clearStream(id);
      else if (finished) this.reconcileFinished(id, before);
      else if (view.thread.status === "waiting_for_you") this.pauseStream(id);
      this.live = this.streams.get(id)?.text ?? "";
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
    const activity = this.activityRevision;
    const plan = this.planRevision;
    const pr = this.prRevision;
    const before = this.streams.get(view.thread.id);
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
        if (this.streams.get(id)?.messageId === answer.id) this.clearStream(id);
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
      // Later status events invalidate this request. An exit or a delta
      // can still overtake it without scheduling another header read.
      const latest = running === this.runningRequest;
      const partial = this.streams.get(current.id);
      if (messages.length && partial && (!partial.messageId || !messages.includes(partial.messageId))) return;
      const sameFinished = turnFinished(fresh.thread.status) && before?.messageId && partial?.messageId === before.messageId;
      const newerText = partial !== undefined && partial !== before && !sameFinished;
      if (latest && turnFinished(fresh.thread.status)) {
        // A retry belongs to the same turn. Don't keep slicing off its
        // earlier deltas if another one arrives during confirmation.
        if (scope !== "confirm" || !newerText) this.reconcileFinished(current.id, before);
        // The delta might precede or follow the backend's terminal snapshot.
        // Bound Git metadata reads per status. If still ambiguous after
        // two confirmations, keep the live reply until the next event.
        if (newerText && retries > 0) window.setTimeout(() => {
          if (this.view === view && request === this.headerRequest && running === this.runningRequest)
            void this.refreshHeader(view, "confirm", retries - 1);
        }, 150);
      }
      if (!newerText) this.applyRunning(view, running, fresh.running);
      // A fresh header can finish a missed turn. Do not regress a terminal
      // status to working on a late response from the previous turn.
      const acceptStatus = latest && !newerText && ["starting", "working", "waiting_for_you"].includes(current.status);
      if (acceptStatus && fresh.thread.status === "waiting_for_you") this.pauseStream(current.id);
      view.thread = {
        ...fresh.thread,
        pr_url: pr === this.prRevision ? fresh.thread.pr_url : current.pr_url,
        status: acceptStatus ? fresh.thread.status : current.status,
        error: acceptStatus ? fresh.thread.error : current.error,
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
        const partial = this.streams.get(id);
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

  private onEvent(e: ThreadEvent) {
    const id = e.thread_id;
    if (e.kind === "process") {
      // A registration starts once and ends once. Ignore delayed exits
      // from earlier runs, and starts delivered after their own exit.
      const last = this.processes.get(id);
      if (last && (e.generation < last.generation ||
          (e.generation === last.generation && (!last.running || e.running)))) return;
      this.processes.set(id, { ...e, revision: ++this.processRevision });
    }
    if (e.kind === "status" || e.kind === "activity" || e.kind === "process" || e.kind === "pr") this.scheduleRefresh();
    let missing: string | undefined;
    const c = this.chat;
    const seat = c?.coordinator?.id === id || c?.reviewer?.id === id;
    if (e.kind === "process" || e.kind === "status" ||
        (e.kind === "delta" && (!this.streams.has(id) || e.message_id !== this.streams.get(id)?.messageId))) {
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
      let partial = this.streams.get(id);
      // A reconnect may have missed both the completion and the next start.
      if (e.turn_id && partial?.turnId !== e.turn_id) partial = undefined;
      if (e.message_id && partial?.messageId && partial.messageId !== e.message_id) partial = undefined;
      const text = (partial?.text ?? "") + e.text;
      this.streams.set(id, {
        ...partial, text, buffer: partial?.buffer ?? Symbol(),
        turnId: e.turn_id ?? partial?.turnId, messageId: e.message_id ?? partial?.messageId,
      });
      if (seat) this.chatLive[id] = text;
    } else if (e.kind === "item" || e.kind === "item_updated" || e.kind === "status") {
      if (endsReply(e)) {
        // A delayed completion may be for an earlier message in this turn.
        const partial = this.streams.get(id);
        const stale = e.kind === "item" ? partial?.messageId && partial.messageId !== e.item.id :
          e.kind === "status" && e.turn_id && partial?.turnId && partial.turnId !== e.turn_id;
        if (stale && e.kind === "status") return;
        if (!stale) {
          if (e.kind === "status") missing = partial?.messageId;
          this.clearStream(id);
        }
      } else if (e.kind === "status") this.transitionStream(id, e.turn_id, e.status === "waiting_for_you");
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
        if (missing) {
          ++this.headerRequest;
          ++this.runningRequest;
          this.workerRecovery.complete(missing);
          this.recoverWorker(v);
        } else void this.refreshHeader(v, "header");
        break;
      case "delta":
        this.live = this.streams.get(id)!.text;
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
