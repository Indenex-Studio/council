import type { ReplyTo } from "./api.svelte";
import { ImageDraft, type TextFile } from "./images.svelte";
import { onForget } from "./historyCache";

// One composer per project in this window. A keyed remount must see pending
// sends and uploads, but a later edit (even identical text) is a new draft.
class ProjectDraft extends ImageDraft {
  readonly takesText = true;
  constructor(private id: string) { super(); }

  capture(join: (before: string, text: string) => string) {
    return (text: string) => {
      if (drafts.get(this.id) === this) this.text = join(this.text, text);
    };
  }

  private value = $state("");
  private revision = 0;
  sending = $state(false);
  /** The message the next one answers. */
  reply = $state.raw<ReplyTo | null>(null);

  get text() {
    return this.value;
  }
  set text(value: string) {
    this.value = value;
    this.revision++;
  }

  async send(submit: (text: string, images: string[], sendId: string, replyTo?: string, files?: TextFile[]) => Promise<void>) {
    if (this.sending || this.blocked || (!this.text.trim() && !this.attached)) return false;
    const revision = this.revision;
    const reply = this.reply;
    const images = this.snapshot(this.text, reply?.id);
    this.sending = true;
    try {
      const rest: [replyTo?: string, files?: TextFile[]] = images.files.length ? [reply?.id, images.files] : reply ? [reply.id] : [];
      await submit(this.text, images.ids, images.sendId, ...rest);
      if (this.reply === reply) this.reply = null;
      if (this.revision === revision) this.text = "";
      images.accept();
      return true;
    } finally {
      this.sending = false;
    }
  }
}

const drafts = new Map<string, ProjectDraft>();
onForget(removal => {
  if (!removal) {
    for (const draft of drafts.values()) draft.forgetImages();
    drafts.clear();
  } else if (removal.kind === "project") {
    drafts.get(removal.id)?.forgetImages();
    drafts.delete(removal.id);
  }
});
export function projectDraft(id: string) {
  let draft = drafts.get(id);
  if (!draft) {
    draft = new ProjectDraft(id);
    drafts.set(id, draft);
  }
  return draft;
}
