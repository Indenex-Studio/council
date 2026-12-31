// Artifacts: the list, the one open in the preview, and "Ask to change" follow-ups.
import { api, type Artifact, type ArtifactKind } from "./api.svelte";
import { Flash } from "./flash.svelte";
import { app } from "./state.svelte";
import { chat } from "./chat.svelte";
import { codeBlocks } from "./markdown";

class ArtifactStore {
  list = $state<Artifact[]>([]);
  /** The artifact open in the preview pane. */
  openId = $state<string | null>(null);
  /** Counts requests to show a preview, so asking for the open one again is noticed too. */
  showRequests = $state(0);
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

  async load() {
    try {
      this.list = await api.artifactsList(null);
    } catch (e) {
      this.error = String(e);
    }
  }

  show(id: string) {
    this.openId = id;
    this.showRequests++;
    app.rightOpen = true;
    app.rightTab = "artifact";
  }

  async create(title: string, kind: ArtifactKind, lang: string | null, content: string, messageId: string | null) {
    const a = await api.artifactCreate({ title, kind, lang, content, message_id: messageId });
    await this.load();
    this.show(a.id);
    return a;
  }

  /**
   * Send the user's change request to the chat seat that made the artifact. When the reply is done,
   * its first code block (or the whole reply) becomes the artifact's next version.
   */
  async askToChange(a: Artifact, version: number, note: string) {
    if (!a.chat_id || !a.source_id) throw new Error("Only artifacts that came from a chat reply can be sent back for changes yet.");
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
    await this.load();
    this.show(artifactId);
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
