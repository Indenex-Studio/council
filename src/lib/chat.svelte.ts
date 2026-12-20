// The open chat (Ask or group) and live updates from the Rust side.
import { api, onEvent, type ChatEvent, type ChatView, type GroupState, type Chat, type AccountLimit } from "./api.svelte";
import { tick } from "svelte";
import { anchor, draftFor, PAGE } from "./timeline.svelte";
import { historyCache, onForget, forgetHistory, MAX_WINDOW, type Removal } from "./historyCache";
import { projects } from "./projects.svelte";
import { refreshLinkedGroups, type Relink } from "./groupLists";
import { Flash } from "./flash.svelte";

export function chatAccessLost(error: unknown) {
  return /no chat with id|mismatched chat|chat changed projects|not paired|isn.t paired|forbidden|unauthorized|access revoked|(?:access|permission) denied|\b(?:401|403)\b/i.test(String(error));
}

class ChatStore {
  recent = $state<Chat[]>([]);
  view = $state.raw<ChatView | null>(null);
  /** Live text for running replies, by message id. */
  live = $state<Record<string, string>>({});
  /** Latest tool/activity line for running replies. */
  activity = $state<Record<string, string>>({});
  group = $state<GroupState | null>(null);
  limits = $state<Record<string, AccountLimit>>({});
  #err = new Flash();
  /** The last error; clears itself after a few seconds. */
  get error(): string | null {
    return this.#err.text;
  }
  set error(v: string | null) {
    this.#err.set(v);
  }
  now = $state(Date.now());
  /** Called after a reply finishes and the visible chat has reloaded. */
  onFinished: ((messageId: string) => void) | null = null;
  /** Completion belongs to the originating chat, including while it is offscreen. */
  onReply: ((chatId: string, messageId: string) => void) | null = null;
  onAccessLost: ((chatId: string) => void) | null = null;
  private started = false;
  private sidebar?: { again: boolean; done: Promise<void>; relinked: Set<string> };
  private recentTimer?: ReturnType<typeof setTimeout>;
  private recentDue = 0;
  private recentPending = false;
  private target: string | null = null;
  private expectedProject: string | null = null;
  private relinking = new Set<string>();
  private pendingPosts = new Set<{ id: string; project: string | null; generation: number; moved: boolean }>();

  // Navigation alone must not cancel a send. A confirmed change of association
  // invalidates the pending round even if the chat later moves back.
  private observeProject(id: string, project: string | null, generation?: number) {
    for (const post of this.pendingPosts) {
      if (post.id === id && (generation === undefined ? post.project !== project : generation > post.generation)) post.moved = true;
    }
  }

  contextReady = $state(false);
  // Only a verified snapshot from this visit can keep an existing preview
  // through a failed refresh. Cached previews and send permissions stay separate.
  #verified = $state.raw<Chat | null>(null);
  get verifiedChat() {
    const c = this.view?.chat;
    return c && (this.contextReady || this.#verified === c) ? c : null;
  }
  verificationFailed = $state(false);
  private visit = 0;
  private request = 0;
  private limit = PAGE;
  // Only the mounted full history owns this index. Never cache it or keep
  // the scroller alive after its component unmounts.
  private expanded?: { positions: Map<string, number>; runningAfter?: string; rescan?: boolean; scroller?: WeakRef<HTMLElement> };
  private followup = false;
  private finished = new Set<string>();
  // A queued Remote event can arrive after the removal notification. Chat
  // IDs are never reused. Retain only IDs for this webview session.
  private removedChats = new Set<string>();
  private streamOwners = new Map<string, { chat: string; project: string | null; retired?: boolean }>();
  private retries = new Map<string, { prefix: number; activity: boolean }>();
  private streamsDuringRead = new Set<string>();
  private expansion?: { limit: number | undefined; scroller?: HTMLElement };
  loading = $state(false);

  constructor() {
    onForget(removal => {
      if (!removal) {
        this.sidebar = undefined;
        clearTimeout(this.recentTimer);
        this.recentTimer = undefined;
        this.recentPending = false;
        this.recentDue = 0;
        this.recent = [];
        this.removedChats.clear();
        this.live = {};
        this.activity = {};
        this.streamOwners.clear();
        this.retries.clear();
      } else {
        if (removal.kind === "chat") {
          this.removedChats.add(removal.id);
          this.recent = this.recent.filter(c => c.id !== removal.id);
          for (const [pid, groups] of Object.entries(projects.groupChats)) {
            if (groups.some(g => g.id === removal.id)) projects.groupChats[pid] = groups.filter(g => g.id !== removal.id);
          }
        }
        if (removal.kind === "project") delete projects.groupChats[removal.id];
        // Only an explicit chat removal proves deletion. A project may have
        // lost the group to a relink while this client was offscreen.
        for (const [id, owner] of this.streamOwners) {
          if (removal.kind === "chat" && owner.chat === removal.id) this.clearStream(id);
          if (removal.kind === "project" && owner.project === removal.id) {
            // Ignore queued fragments of this reply until it finishes or we
            // learn that the conversation survived under another association.
            this.clearStream(id, true);
          }
        }
      }
      if (!removal || (removal.kind === "chat" && removal.id === this.target) ||
          (removal.kind === "project" && this.expectedProject === removal.id)) void this.open(null);
    });
  }

  async init() {
    if (this.started) return;
    this.started = true;
    await onEvent<Removal>("history-removed", forgetHistory);
    await onEvent<Relink>("chat-relinked", e => {
      if (this.removedChats.has(e.chat_id)) return;
      const generation = e.association_generation;
      if (generation !== undefined && this.view?.chat.id === e.chat_id && this.view.chat.association_generation > generation) return;
      if (!refreshLinkedGroups(e, projects.groupChats, id => void projects.loadGroupChats(id))) return;
      this.observeProject(e.chat_id, e.project_id, generation);
      this.sidebar?.relinked.add(e.chat_id);
      if (e.project_id) this.recent = this.recent.filter(c => c.id !== e.chat_id);
      this.queueRecent();
      if (generation !== undefined && this.view?.chat.id === e.chat_id && this.view.chat.association_generation >= generation) return;
      this.onAccessLost?.(e.chat_id);
      for (const [id, owner] of this.streamOwners) {
        if (owner.chat !== e.chat_id) continue;
        if (owner.retired) this.streamOwners.delete(id);
        else owner.project = null; // wait for a verified snapshot to assign ownership
      }
      historyCache.drop("chat", e.chat_id);
      if (this.target !== e.chat_id || this.relinking.has(e.chat_id)) return;
      if (this.expectedProject === e.project_id) {
        if (generation !== undefined) void this.open(e.chat_id, e.project_id);
        return;
      }
      void this.open(null);
      this.error = "This chat moved to another project. Reopen it from its new location.";
    });
    await onEvent<ChatEvent>("chat-event", (e) => this.onChatEvent(e));
    await onEvent<GroupState>("group-state", (g) => {
      if (this.removedChats.has(g.chat_id) || this.target !== g.chat_id) return;
      this.group = g;
      if (!g.running) this.eventReload();
    });
    await onEvent<AccountLimit>("account-limit", (l) => (this.limits[l.account_id] = l));
    for (const l of await api.accountLimits()) this.limits[l.account_id] = l;
    setInterval(() => (this.now = Date.now()), 500);
    await this.loadRecent();
  }

  // A notification requests a fresh snapshot without cancelling publication
  // of the one in flight. Keep a single trailing read and never slide its deadline.
  private queueRecent() {
    this.recentPending = true;
    if (this.sidebar || this.recentTimer !== undefined) return;
    const wait = this.recentDue - Date.now();
    if (wait > 0) {
      this.recentTimer = setTimeout(() => {
        this.recentTimer = undefined;
        if (this.recentPending) this.queueRecent();
      }, wait);
      return;
    }
    this.recentDue = Date.now() + 200;
    void this.loadRecent();
  }

  loadRecent(): Promise<void> {
    // One list read per burst, plus one trailing read if it was superseded.
    // A reset detaches the old owner, including its queued follow-up.
    if (this.sidebar) {
      this.sidebar.again = true;
      return this.sidebar.done;
    }
    const owner = { again: false, done: Promise.resolve(), relinked: new Set<string>() };
    this.sidebar = owner;
    owner.done = (async () => {
      do {
        owner.again = false;
        owner.relinked.clear();
        this.recentPending = false;
        try {
          const rows = await api.chatsRecent();
          if (this.sidebar !== owner) return;
          if (!owner.again) this.recent = rows.filter(c =>
            !c.project_id && !this.removedChats.has(c.id) && !owner.relinked.has(c.id));
        } catch (e) {
          if (this.sidebar !== owner) return;
          if (!owner.again) this.error = String(e);
        }
      } while (owner.again);
      if (this.sidebar === owner) {
        this.sidebar = undefined;
        if (this.recentPending) this.queueRecent();
      }
    })();
    return owner.done;
  }

  async open(id: string | null, projectId: string | null = null) {
    this.#verified = null;
    this.verificationFailed = false;
    this.expectedProject = projectId;
    this.contextReady = false;
    this.visit++;
    this.followup = false;
    this.request++;
    this.target = id;
    this.limit = PAGE;
    this.expanded = undefined;
    this.expansion = undefined;
    this.finished.clear();
    this.error = null;
    this.group = null;
    this.loading = false;
    const cached = id ? historyCache.get<ChatView>("chat", id, projectId ?? "") : undefined;
    if (cached && id) this.limit = historyCache.windowSize("chat", id);
    this.view = (cached?.chat.project_id ?? null) === projectId ? cached ?? null : null;
    if (id) await this.read(id, this.view ?? undefined);
  }

  async relink(id: string, project: string | null) {
    const from = this.expectedProject;
    if (!this.contextReady || this.view?.chat.id !== id || this.view.chat.kind !== "group" ||
        from === project || groupDraft(id, from).posting) return false;
    const generation = this.view.chat.association_generation;
    const visit = this.visit;
    this.relinking.add(id);
    this.request++;
    this.#verified = null;
    this.contextReady = false;
    this.view = null;
    this.loading = true;
    historyCache.drop("chat", id);
    let failure: string | undefined;
    try {
      await api.chatSetProject(id, project, from, generation);
      this.onAccessLost?.(id);
    } catch (e) {
      failure = String(e);
    } finally {
      this.relinking.delete(id);
      historyCache.drop("chat", id);
    }
    if (this.target !== id) return false;
    if (visit !== this.visit || failure !== undefined) {
      await this.open(id, this.expectedProject);
      if (failure && this.target === id) this.error = failure;
      return false;
    }
    // The caller opens the destination route. No old read can reattach here.
    await this.open(null);
    return true;
  }

  async older(scroller?: HTMLElement, all = false) {
    if (!this.target || this.expanded) return;
    scroller?.dispatchEvent(new Event("unpin"));
    // Keep the displayed window committed until the expanded read succeeds.
    this.expansion = { limit: all ? undefined : this.limit + PAGE, scroller };
    this.error = null;
    await this.read(this.target);
  }

  private async read(id: string, cached?: ChatView) {
    if (this.relinking.has(id)) return;
    this.verificationFailed = false;
    const scope = this.expectedProject ?? "";
    const request = ++this.request;
    this.followup = false;
    // Keep completions that arrive during this read for the trailing request.
    const expansion = this.expansion;
    const expanded = this.expanded;
    const prior = expanded && this.view;
    const after = prior?.messages.at(-1)?.id;
    const finished = [...this.finished].slice(0, after ? PAGE : undefined);
    this.streamsDuringRead.clear();
    const limit = expansion ? expansion.limit : this.limit;
    this.loading = true;
    try {
      const response = after ? await api.chatGet(id, PAGE, undefined, after, finished, expanded?.runningAfter)
        : cached?.revision ? await api.chatGet(id, limit, cached.revision) : await api.chatGet(id, limit);
      if (request !== this.request || id !== this.target) return;
      if (response.chat.id === id) this.observeProject(id, response.chat.project_id ?? null, response.chat.association_generation);
      if (response.chat.id !== id || (response.chat.project_id ?? null) !== this.expectedProject || response.messages.some(m => m.chat_id !== id) ||
          (response.unchanged && (!cached || response.revision !== cached.revision))) throw new Error("Mismatched chat");
      let v = response.unchanged && cached
        ? { ...response, messages: cached.messages, has_older: cached.has_older, unchanged: false }
        : response;
      const received = v.messages;
      let restore = limit ? anchor(expansion?.scroller) : undefined;
      if (expanded && prior && after) {
        if (prior.chat.association_generation !== v.chat.association_generation || response.unchanged) {
          throw new Error("Mismatched chat association");
        }
        const messages = received.length ? prior.messages.slice() : prior.messages;
        let patched = false;
        for (const row of received) {
          const index = expanded.positions.get(row.id);
          if (index === undefined) {
            expanded.positions.set(row.id, messages.length);
            messages.push(row);
          } else {
            messages[index] = row;
            patched = true;
          }
        }
        if (patched) restore = anchor(expanded.scroller?.deref());
        v = { ...v, messages, revision: "", has_older: false };
        expanded.runningAfter = response.running_after ?? undefined;
        this.followup ||= !!expanded.runningAfter || !!expanded.rescan || !!response.has_newer || this.finished.size > finished.length;
        if (!expanded.runningAfter) expanded.rescan = false;
      } else if (limit === undefined || expanded) {
        this.expanded = {
          positions: new Map(received.map((m, i) => [m.id, i])),
          scroller: expansion?.scroller ? new WeakRef(expansion.scroller) : expanded?.scroller,
        };
      }
      if (!this.followup) {
        if (!this.expanded && limit && limit <= MAX_WINDOW) historyCache.put(id, v, scope, limit);
        else {
          historyCache.put(id, { ...v, messages: v.messages.slice(-PAGE), revision: "", has_older: v.has_older || v.messages.length > PAGE }, scope);
        }
      }
      this.limit = limit ?? PAGE;
      this.expansion = undefined;
      this.view = v;
      this.#verified = v.chat;
      this.contextReady = true;
      for (const m of received) {
        const owner = this.streamOwners.get(m.id);
        if (owner) {
          owner.project = this.expectedProject;
          owner.retired = false;
        }
        if (m.status !== "running" && !this.streamsDuringRead.has(m.id) && !this.retries.has(m.id)) this.clearStream(m.id);
      }
      for (const message of finished) {
        if (request !== this.request) return;
        if (response.has_newer && !expanded?.positions.has(message)) continue;
        this.finished.delete(message);
        this.onFinished?.(message);
      }
      if (restore) {
        await tick();
        if (request === this.request) restore();
      }
    } catch (e) {
      if (request === this.request) {
        this.expansion = undefined;
        if (expanded) expanded.runningAfter = undefined;
        this.error = String(e);
        if (chatAccessLost(e)) {
          this.#verified = null;
          this.onAccessLost?.(id);
          this.followup = false;
          this.expanded = undefined;
          historyCache.drop("chat", id);
          this.view = null;
          this.contextReady = false;
          this.verificationFailed = true;
        } else if (!expansion || !this.contextReady) {
          this.contextReady = false;
          this.verificationFailed = true;
        }
      }
    } finally {
      if (request === this.request) {
        this.loading = false;
        if (this.followup && id === this.target) this.eventReload();
      }
    }
  }

  async verifyAgain() {
    if (!this.target || !this.verificationFailed) return;
    this.error = null;
    await this.read(this.target, this.view ?? undefined);
  }

  // Matching notifications share the pending read. Publish it even under
  // continuous traffic, then service the entire burst with one more read.
  private eventReload() {
    if (!this.target || this.relinking.has(this.target)) return;
    if (this.loading) {
      // A replacement read can consume followup before this page returns.
      // Keep changes behind the cursor on the visit until the scan finishes.
      if (this.expanded) this.expanded.rescan = true;
      this.followup = true;
    } else void this.reload(true);
  }

  async reload(background = false) {
    const visit = this.visit;
    if (this.target) await this.read(this.target);
    if (visit !== this.visit || this.loading) return;
    if (background) this.queueRecent();
    else await this.loadRecent();
  }

  private clearStream(id: string, retire = false) {
    const owner = this.streamOwners.get(id);
    if (retire && owner) owner.retired = true;
    else this.streamOwners.delete(id);
    this.retries.delete(id);
    delete this.live[id];
    delete this.activity[id];
  }

  async retry(id: string) {
    if (this.retries.has(id)) return;
    // A rejected retry belongs to the still-running attempt. Keep rendering it
    // while awaiting IPC. On success only discard data from before the call.
    const attempt = { prefix: this.live[id]?.length ?? 0, activity: false };
    this.retries.set(id, attempt);
    this.error = null;
    try {
      await api.replyRetry(id);
      if (this.retries.get(id) !== attempt) return; // finished or removed
      if (attempt.prefix) this.live[id] = this.live[id].slice(attempt.prefix);
      if (!attempt.activity) delete this.activity[id];
    } catch (e) {
      if (this.retries.get(id) === attempt) this.error = String(e);
    } finally {
      if (this.retries.get(id) === attempt) this.retries.delete(id);
    }
  }

  private onChatEvent(e: ChatEvent) {
    if (this.removedChats.has(e.chat_id)) return;
    // Running retries may be older than the window and vanish from the next
    // snapshot. Finish them by ID, before any delayed reload can race a retry.
    if (e.kind === "finished") {
      this.clearStream(e.message_id);
      this.onReply?.(e.chat_id, e.message_id);
    }
    if (e.kind === "delta" || e.kind === "activity") {
      const owner = this.streamOwners.get(e.message_id);
      // A newly opened association can receive deltas before its initial
      // snapshot or relink notification arrives. Buffer them for that view.
      if (owner?.retired && (this.target !== e.chat_id || this.expectedProject === owner.project)) return;
      if (!owner || owner.retired) {
        this.streamOwners.set(e.message_id, {
          chat: e.chat_id, project: e.chat_id === this.target ? this.expectedProject : null,
        });
      }
      if (this.loading && e.chat_id === this.target) this.streamsDuringRead.add(e.message_id);
      const attempt = this.retries.get(e.message_id);
      if (attempt && e.kind === "activity") attempt.activity = true;
    }
    if (e.kind === "delta") this.live[e.message_id] = (this.live[e.message_id] ?? "") + e.text;
    else if (e.kind === "activity") this.activity[e.message_id] = e.text;
    if (e.kind === "changed" || e.kind === "finished") historyCache.drop("chat", e.chat_id);
    if (this.target !== e.chat_id) {
      if (e.kind === "changed") this.queueRecent();
      return;
    }
    if (e.kind === "finished") {
      this.finished.add(e.message_id);
      this.eventReload();
    } else if (e.kind === "changed") this.eventReload();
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

  // A post belongs to the originating chat even if the composer unmounts. Keep
  // the lock on its draft so a quick return cannot submit the same post twice.
  async postGroup(id: string, only: string | null, running: boolean) {
    if (!this.contextReady || this.view?.chat.id !== id || this.view.chat.kind !== "group") return;
    const project = this.expectedProject;
    const draft = groupDraft(id, project);
    if (draft.posting || draft.blocked || (!draft.text.trim() && !draft.pending.length)) return;
    const generation = this.view.chat.association_generation;
    const images = draft.snapshot(draft.text, [project, generation]);
    const post = { id, project, generation, moved: false };
    this.pendingPosts.add(post);
    const revision = draft.revision;
    let removed = false;
    const stop = onForget(removal => {
      if (!removal || (removal.kind === "chat" && removal.id === id) ||
          (removal.kind === "project" && removal.id === project)) removed = true;
    });
    draft.posting = true;
    draft.postError = "";
    try {
      await api.groupPost(id, draft.text, project, generation, images.ids, images.sendId);
      images.accept();
      if (removed) return;
      if (post.moved) {
        draft.postError = "Message posted, but the chat changed projects. No new round was started.";
        return;
      }
      if (draft.revision === revision) draft.text = "";
      // An active round already picks up the posted message.
      if (!running) await api.groupRun(id, 1, only, project, generation);
    } catch (e) {
      if (!removed) draft.postError = String(e);
    } finally {
      this.pendingPosts.delete(post);
      draft.posting = false;
      stop();
    }
  }

  async send(prompt: string, accountIds: string[], displayed?: () => void) {
    if (this.target && (!this.contextReady || this.view?.chat.kind !== "ask")) return false;
    const visit = this.visit;
    const chatId = this.target;
    const owner = draftFor("ask:" + (chatId ?? "new"));
    if (owner.posting || owner.blocked) return false;
    const images = owner.snapshot(prompt, accountIds);
    const revision = owner.revision;
    owner.posting = true;
    this.error = null;
    try {
      const r = await api.askSend(chatId, prompt, accountIds, images.ids, images.sendId);
      images.accept();
      // Acceptance belongs to the submitted revision even after navigation.
      if (owner.revision === revision && owner.text === prompt) owner.text = "";
      if (visit !== this.visit) return true;
      const read = this.target === r.chat_id ? this.read(r.chat_id) : this.open(r.chat_id);
      const destination = this.visit;
      await read;
      if (displayed && destination === this.visit && this.view?.chat.id === r.chat_id) {
        setTimeout(() => {
          if (destination === this.visit && this.view?.chat.id === r.chat_id) displayed();
        }, 60);
      }
      return true;
    } catch (e) {
      if (visit === this.visit) this.error = String(e);
      return false;
    } finally { owner.posting = false; }
  }
}

export function groupDraft(id: string, project: string | null) {
  return draftFor("group:" + id + (project ? ":" + project : ""), project ?? undefined);
}

export const chat = new ChatStore();

export function fmtSecs(ms: number): string {
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)} s`;
  return `${Math.floor(s / 60)} min ${Math.round(s % 60)} s`;
}

export const statusLabel: Record<string, string> = {
  running: "Writing…",
  done: "Done",
  failed: "Failed",
  stopped: "Stopped",
  usage_limit: "Usage limit",
  not_signed_in: "Signed out",
  timed_out: "Timed out",
};
