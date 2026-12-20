// Artifacts: the list, the one open in the preview, and "Ask to change" follow-ups.
import { api, isRemote, onEvent, type Artifact, type ArtifactKind } from "./api.svelte";
import { Flash } from "./flash.svelte";
import { app } from "./state.svelte";
import { chat } from "./chat.svelte";
import { codeBlocks } from "./markdown";

class ArtifactStore {
  // artifacts_list(null) is the standalone catalog, not a union of all projects.
  list = $state.raw<Artifact[]>([]);
  #project = $state.raw<{ id: string; rows: Artifact[] } | null>(null);
  #selected = $state<string | null>(null);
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
  /** Reply message id → artifact id: when that reply finishes, its code becomes a new version. */
  pendingChanges = $state<Record<string, string>>({});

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
    const c = chat.contextReady && chat.view?.chat;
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

  get openId() {
    const rows = this.choices;
    return rows.find(a => a.id === this.#selected)?.id ?? rows[0]?.id ?? null;
  }

  listen() {
    let stopped = false;
    const refresh = () => {
      if (stopped) return;
      void this.load(null);
      if (this.projectId) void this.load(this.projectId);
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
      this.#globalRequest++;
      this.#projectRequest++;
      this.#action++;
      this.#selected = null;
      this.list = [];
      this.#project = null;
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
      if (current()) this.error = String(e);
    }
  }

  select(id: string) {
    this.#selected = id;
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
    if (!a.chat_id || !a.source_id) throw new Error("Only artifacts that came from a chat reply can be sent back for changes yet.");
    const route = app.view, chatId = this.chatId, action = this.#action;
    const view = await api.chatGet(a.chat_id);
    const msg = view.messages.find((m) => m.id === a.source_id);
    const seat = view.seats.find((s) => s.id === msg?.seat_id);
    if (!seat || view.chat.kind !== "ask") throw new Error("The chat seat that made this artifact can't take follow-ups any more.");
    const content = await api.artifactRead(a.id, version);
    const fence = "`".repeat(Math.max(3, longestRun(content) + 1));
    const prompt = `Please change the artifact “${a.title}” (version ${version}) as follows:\n\n${note}\n\nHere is the current content:\n\n${fence}${a.lang ?? a.kind}\n${content}\n${fence}\n\nReply with the complete updated content in a single code block.`;
    await api.askSend(a.chat_id, prompt, [seat.account_id]);
    const after = await api.chatGet(a.chat_id);
    const reply = [...after.messages].reverse().find((m) => m.seat_id === seat.id && m.status === "running");
    if (reply) this.pendingChanges[reply.id] = a.id;
    if (action !== this.#action || route !== app.view || chatId !== this.chatId) return;
    app.view = { kind: "ask" };
    await chat.open(a.chat_id);
  }

  /** Called when a chat reply finishes. */
  async onReplyFinished(messageId: string) {
    const artifactId = this.pendingChanges[messageId];
    if (!artifactId) return;
    delete this.pendingChanges[messageId];
    const view = chat.view;
    const m = view?.messages.find((x) => x.id === messageId);
    if (!m || m.status !== "done") return;
    const blocks = codeBlocks(m.text);
    const content = blocks.length ? blocks[0].code : m.text;
    await api.artifactSave(artifactId, content, "Changed on request", m.label);
  }
}

function longestRun(s: string): number {
  let best = 0;
  for (const m of s.matchAll(/`+/g)) best = Math.max(best, m[0].length);
  return best;
}

export const artifacts = new ArtifactStore();
chat.onFinished = (id) => void artifacts.onReplyFinished(id);

export const kindLabel: Record<ArtifactKind, string> = {
  html: "HTML page",
  md: "Document",
  code: "Code",
  svg: "SVG image",
  mermaid: "Diagram",
  csv: "Table",
};
