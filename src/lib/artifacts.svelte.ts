// Artifacts: the list, the one open in the preview, and "Ask to change" follow-ups.
import { api, isRemote, onEvent, type Artifact, type ArtifactKind } from "./api.svelte";
import { Flash } from "./flash.svelte";
import { app } from "./state.svelte";
import { chat, chatAccessLost } from "./chat.svelte";
import { onForget } from "./historyCache";
import { codeBlocks } from "./markdown";

// Webview memory only. Keep the base revision with the user's input, even
// when a newer revision arrives while the preview is unmounted.
export class ArtifactDraft {
  mode = $state<"edit" | "ask" | null>(null);
  version = 0;
  text = $state<string | null>(null);
  note = $state("");
  request = $state("");
  revoked = $state(false);

  constructor(readonly id: string, readonly chatId: string | null, readonly projectId: string | null) {}

  revoke() {
    this.revoked = true;
    this.text = null;
    this.mode = null;
    this.note = this.request = "";
  }
}

type PendingChange = {
  owner: ArtifactDraft; chatId: string; generation: number;
  seatId: string; accountId: string; reading?: boolean; again?: boolean;
};

// Use the same checked chat snapshot as the timeline. The cursor plus refresh
// fetches this exact message even if it predates the visible history window.
async function sourceReply(chatId: string, id: string) {
  const view = await api.chatGet(chatId, 1, undefined, id, [id]);
  const reply = view.messages.find(m => m.id === id && m.chat_id === chatId && m.speaker === "seat");
  const seat = view.seats.find(s => s.id === reply?.seat_id && s.chat_id === chatId && s.role === "ask");
  if (view.chat.id !== chatId || !reply) {
    throw new Error("Mismatched chat or reply for this artifact.");
  }
  if (view.chat.kind !== "ask" || view.chat.project_id !== null || !seat) {
    throw new Error("The chat seat that made this artifact can't take follow-ups any more.");
  }
  return { reply, seat, generation: view.chat.association_generation };
}

class ArtifactStore {
  // artifacts_list(null) is the standalone catalog, not a union of all projects.
  list = $state.raw<Artifact[]>([]);
  #project = $state.raw<{ id: string; rows: Artifact[] } | null>(null);
  #selected = $state<Record<string, string>>({});
  #drafts = new Map<string, ArtifactDraft>();
  #pending = new Map<string, PendingChange>();
  #globalRequest = 0;
  #projectRequest = 0;
  #action = 0;
  #listening = false;
  #err = new Flash();
  /** The last error; clears itself after a few seconds. */
  get error(): string | null {
    return this.#err.text;
  }
  set error(v: string | null) {
    this.#err.set(v);
  }

  constructor() {
    chat.onReply = (chatId, id) => void this.onReplyFinished(chatId, id);
    chat.onAccessLost = id => this.revoke(d => d.chatId === id);
    onForget(removal => {
      if (!removal) this.reset();
      else if (removal.kind === "chat") this.revoke(d => d.chatId === removal.id);
      else if (removal.kind === "project") {
        this.revoke(d => d.projectId === removal.id);
        if (this.projectId === removal.id) this.switchProject(null);
      }
    });
  }

  private revoke(matches: (draft: ArtifactDraft) => boolean) {
    for (const [key, draft] of this.#drafts) {
      if (!matches(draft)) continue;
      draft.revoke();
      this.#drafts.delete(key);
    }
    for (const [id, change] of this.#pending) if (change.owner.revoked) this.#pending.delete(id);
  }

  forgetArtifact(id: string) {
    this.revoke(d => d.id === id);
  }

  private reset() {
    this.revoke(() => true);
    this.#globalRequest++;
    this.#projectRequest++;
    this.#action++;
    this.#selected = {};
    this.list = [];
    this.#project = null;
  }

  get projectId() {
    const v = app.view;
    return v.kind === "project" ? v.id : v.kind === "thread" ? v.projectId : null;
  }

  get projectList() {
    // A route change can render before the switch effect runs.
    const project = this.#project;
    return project && project.id === this.projectId ? project.rows : [];
  }

  get chatId() {
    const v = app.view;
    const c = chat.verifiedChat;
    if (!c) return null;
    if (v.kind === "ask" && !c.project_id) return c.id;
    if (v.kind === "project" && v.section === "group" && v.chat === c.id && v.id === c.project_id) return c.id;
    return null;
  }

  get choices() {
    const v = app.view;
    if (v.kind === "ask" || (v.kind === "project" && v.section === "group")) {
      // Reply artifacts stay in the standalone catalog even for a linked group.
      const id = this.chatId;
      return id ? this.list.filter(a => a.chat_id === id) : [];
    }
    if (this.projectId) return this.projectList;
    return v.kind === "artifacts" ? this.list : [];
  }

  get previewScope() {
    const c = this.chatId ? chat.verifiedChat : null;
    return JSON.stringify([this.projectId, c?.id, c?.association_generation]);
  }

  draftFor(a: Artifact) {
    const key = JSON.stringify([this.previewScope, a.project_id, a.chat_id, a.id]);
    let draft = this.#drafts.get(key);
    if (!draft) {
      draft = new ArtifactDraft(a.id, a.chat_id, a.project_id ?? this.projectId);
      this.#drafts.set(key, draft);
    }
    return draft;
  }

  get openId() {
    const rows = this.choices;
    const selected = this.#selected[this.previewScope];
    return rows.find(a => a.id === selected)?.id ?? rows[0]?.id ?? null;
  }

  listen() {
    let stopped = false;
    const refresh = () => {
      if (stopped) return;
      void this.load(null);
      if (this.projectId) void this.load(this.projectId);
      for (const [id, change] of this.#pending) void this.onReplyFinished(change.chatId, id);
    };
    const subscriptions = [
      onEvent<Pick<Artifact, "id" | "project_id">>("artifact-changed", ({ project_id }) => {
        if (!stopped && (project_id === null || project_id === this.projectId)) void this.load(project_id);
      }),
    ];
    if (isRemote) subscriptions.push(onEvent("remote-reconnected", refresh));
    // Subscribe before taking the snapshot so no write falls into the gap.
    const ready = Promise.allSettled(subscriptions);
    void ready.then(results => {
      if (!stopped) {
        for (const result of results) {
          if (result.status === "rejected") this.error = String(result.reason);
        }
        this.#listening = true;
        refresh();
      }
    });
    return () => {
      stopped = true;
      this.#listening = false;
      void ready.then(results => {
        for (const result of results) if (result.status === "fulfilled") result.value();
      });
      this.reset();
    };
  }

  switchProject(id: string | null) {
    this.#projectRequest++;
    this.#project = null;
    if (id && this.#listening) void this.load(id);
  }

  async load(project: string | null) {
    const request = project ? ++this.#projectRequest : ++this.#globalRequest;
    const current = () => project
      ? request === this.#projectRequest && project === this.projectId
      : request === this.#globalRequest;
    try {
      const rows = await api.artifactsList(project);
      if (!current()) return;
      const scoped = rows.filter(a => a.project_id === project && a.latest > 0);
      if (project) this.#project = { id: project, rows: scoped };
      else this.list = scoped;
    } catch (e) {
      if (!current()) return;
      if (chatAccessLost(e)) {
        if (project) {
          this.revoke(d => d.projectId === project);
          this.#project = null;
        } else {
          const ids = new Set(this.list.map(a => a.id));
          this.revoke(d => ids.has(d.id));
          this.list = [];
        }
      }
      this.error = String(e);
    }
  }

  select(id: string) {
    this.#selected[this.previewScope] = id;
  }

  show(id: string) {
    if (!this.choices.some(a => a.id === id)) {
      // An explicit global quick-switcher pick belongs in its own catalog.
      if (!this.list.some(a => a.id === id)) return;
      app.view = { kind: "artifacts" };
    }
    this.#action++;
    this.select(id);
    app.rightOpen = true;
    app.rightTab = "artifact";
  }

  async create(title: string, kind: ArtifactKind, lang: string | null, content: string, messageId: string | null) {
    const action = ++this.#action;
    const request = this.#globalRequest;
    const route = app.view, chatId = this.chatId, open = app.rightOpen, tab = app.rightTab;
    const a = await api.artifactCreate({ title, kind, lang, content, message_id: messageId });
    // The command can complete before the notification reaches this window.
    if (request === this.#globalRequest) void this.load(null);
    // Only an explicit local creation can open the pane, and only while the
    // initiating view and pane are still current. Events never navigate.
    if (action === this.#action && route === app.view && chatId === this.chatId && a.chat_id === chatId &&
        open === app.rightOpen && tab === app.rightTab && a.project_id === null) {
      if (!this.list.some(row => row.id === a.id)) this.list = [a, ...this.list];
      this.show(a.id);
    }
    return a;
  }

  /**
   * Send the user's change request to the chat seat that made the artifact. When the reply is done,
   * its first code block (or the whole reply) becomes the artifact's next version.
   */
  async askToChange(a: Artifact, version: number, note: string) {
    if (a.project_id || a.source_kind !== "message" || !a.chat_id || !a.source_id) {
      throw new Error("Only artifacts that came from a chat reply can be sent back for changes yet.");
    }
    const chatId = a.chat_id;
    const owner = this.draftFor(a);
    const { seat, generation } = await sourceReply(chatId, a.source_id);
    if (owner.revoked) return;
    const content = await api.artifactRead(a.id, version);
    if (owner.revoked) return;
    const fence = "`".repeat(Math.max(3, longestRun(content) + 1));
    const prompt = `Please change the artifact “${a.title}” (version ${version}) as follows:\n\n${note}\n\nHere is the current content:\n\n${fence}${a.lang ?? a.kind}\n${content}\n${fence}\n\nReply with the complete updated content in a single code block.`;
    const sent = await api.askSend(chatId, prompt, [seat.account_id]);
    if (owner.revoked) return;
    if (sent.chat_id !== chatId || sent.reply_ids?.length !== 1) throw new Error("Missing artifact reply ID");
    const [id] = sent.reply_ids;
    this.#pending.set(id, { owner, chatId, generation, seatId: seat.id, accountId: seat.account_id });
    // A fast reply may already have finished before ask_send returned its ID.
    void this.onReplyFinished(chatId, id);
  }

  private async onReplyFinished(chatId: string, id: string) {
    const change = this.#pending.get(id);
    if (!change || change.chatId !== chatId) return;
    if (change.reading) {
      change.again = true;
      return;
    }
    change.reading = true;
    try {
      const { reply, seat, generation } = await sourceReply(chatId, id);
      if (change.owner.revoked || this.#pending.get(id) !== change) return;
      if (generation !== change.generation || seat.id !== change.seatId || seat.account_id !== change.accountId) {
        throw new Error("Mismatched chat association or seat");
      }
      if (reply.status === "running") return;
      // Claim a terminal reply before awaiting the write. Duplicate events
      // must never append another version, even while a save is in flight.
      this.#pending.delete(id);
      if (reply.status !== "done") return;
      const content = codeBlocks(reply.text)[0]?.code ?? reply.text;
      await api.artifactSave(change.owner.id, content, "Changed on request", reply.label);
    } catch (e) {
      if (change.owner.revoked) return;
      if (chatAccessLost(e)) this.revoke(d => d.chatId === chatId);
      this.error = String(e);
    } finally {
      change.reading = false;
      if (change.again && this.#pending.get(id) === change) {
        change.again = false;
        void this.onReplyFinished(chatId, id);
      }
    }
  }
}

function longestRun(s: string): number {
  let best = 0;
  for (const m of s.matchAll(/`+/g)) best = Math.max(best, m[0].length);
  return best;
}

export const artifacts = new ArtifactStore();

export const kindLabel: Record<ArtifactKind, string> = {
  html: "HTML page",
  md: "Document",
  code: "Code",
  svg: "SVG image",
  mermaid: "Diagram",
  csv: "Table",
};
