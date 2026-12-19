import type { ReplyTarget } from "./inlineReply";
// The open chat (Ask or group) and live updates from the Rust side.
import { api, onEvent, type ChatEvent, type ChatView, type GroupState, type Chat, type AccountLimit } from "./api.svelte";
import { Flash } from "./flash.svelte";

class ChatStore {
  recent = $state<Chat[]>([]);
  view = $state<ChatView | null>(null);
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
  /** Called after a reply finishes and the chat has reloaded (artifact "Ask to change" uses it). */
  onFinished: ((messageId: string) => void) | null = null;
  private started = false;

  async init() {
    if (this.started) return;
    this.started = true;
    await onEvent<ChatEvent>("chat-event", (e) => this.onChatEvent(e));
    await onEvent<GroupState>("group-state", (g) => {
      if (this.view?.chat.id === g.chat_id) this.group = g;
      if (!g.running) void this.reload();
    });
    await onEvent<AccountLimit>("account-limit", (l) => (this.limits[l.account_id] = l));
    for (const l of await api.accountLimits()) this.limits[l.account_id] = l;
    setInterval(() => (this.now = Date.now()), 500);
    await this.loadRecent();
  }

  async loadRecent() {
    try {
      this.recent = await api.chatsRecent();
    } catch (e) {
      this.error = String(e);
    }
  }

  private navigation = 0;
  async open(id: string | null) {
    this.error = null;
    const version = ++this.navigation;
    this.group = null;
    if (!id) {
      this.view = null;
      return;
    }
    const next = await api.chatGet(id);
    if (version === this.navigation) this.view = next;
  }

  async reload() {
    if (!this.view) return;
    const id = this.view.chat.id;
    const v = await api.chatGet(id);
    if (this.view?.chat.id === id) this.view = v;
    // Drop live text for replies that have finished.
    for (const m of v.messages) if (m.status !== "running") delete this.live[m.id];
    await this.loadRecent();
  }

  private onChatEvent(e: ChatEvent) {
    if (e.kind === "delta") this.live[e.message_id] = (this.live[e.message_id] ?? "") + e.text;
    else if (e.kind === "activity") this.activity[e.message_id] = e.text;
    if (this.view?.chat.id !== e.chat_id) {
      if (e.kind === "changed") void this.loadRecent();
      return;
    }
    if (e.kind === "finished") void this.reload().then(() => this.onFinished?.(e.message_id));
    else if (e.kind === "changed") void this.reload();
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

  async send(prompt: string, accountIds: string[], replyTo: ReplyTarget | null = null, sendId?: string) {
    const version = this.navigation;
    const chatId = this.view?.chat.kind === "ask" ? this.view.chat.id : null;
    const r = await this.run(() => api.askSend(chatId, prompt, accountIds, replyTo, sendId));
    if (r && version === this.navigation) await this.run(() => this.open(r.chat_id));
    return !!r;
  }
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
