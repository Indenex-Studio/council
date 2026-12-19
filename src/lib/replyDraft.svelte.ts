import { isSend } from "./enter";
import { type Preview, type ReplyTarget, type Source } from "./inlineReply";

// Window-local, like the other composer state. Async work holds the originating
// draft even if a switch remounts the view before delivery completes.
class Draft {
  text = $state("");
  reply = $state<Preview | null>(null);
  sending = $state(false);
  pending = $state<{ id: string; url: string }[]>([]);
  adding = $state(0);
  recipient = $state("");
  private attempt?: { payload: string; id: string };

  onKey(e: KeyboardEvent, send: () => Promise<void>) {
    if (e.key === "Escape" && !e.isComposing && this.reply) {
      e.preventDefault();
      e.stopPropagation();
      this.reply = null;
    } else if (isSend(e)) {
      e.preventDefault();
      void send();
    }
  }

  async submit(send: (text: string, replyTo: ReplyTarget | null, images: string[], sendId: string) => Promise<boolean>) {
    if (this.sending || this.adding || (!this.text.trim() && !this.pending.length)) return false;
    const { text, reply } = this;
    const images = this.pending.map(p => p.id);
    const target = reply ? { id: reply.id, revision: reply.revision } : null;
    const payload = JSON.stringify([text, target, images, this.recipient]);
    if (this.attempt?.payload !== payload) {
      // getRandomValues also works on Remote pages without randomUUID.
      const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), n => n.toString(16).padStart(2, "0")).join("");
      this.attempt = { payload, id };
    }
    this.sending = true;
    try {
      if (!await send(text, target, images, this.attempt.id)) return false;
      this.attempt = undefined;
      if (this.text === text) this.text = "";
      if (this.reply === reply) this.reply = null;
      this.pending = this.pending.filter(p => !images.includes(p.id));
      return true;
    } finally {
      this.sending = false;
    }
  }
}

const drafts = new Map<string, Draft>();
export function draftFor(key: string) {
  let draft = drafts.get(key);
  if (!draft) drafts.set(key, draft = new Draft());
  return draft;
}

export function chooseReply(draft: Draft, message: Source | null, field?: HTMLTextAreaElement) {
  if (message && !message.reply_source) return;
  draft.reply = message?.reply_source ? { ...message.reply_source } : null;
  field?.focus();
}
