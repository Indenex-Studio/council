import { ImageDraft } from "./images.svelte";
import { onForget } from "./historyCache";

// One composer per project in this window. A keyed remount must see pending
// sends and uploads, but a later edit (even identical text) is a new draft.
class ProjectDraft extends ImageDraft {
  constructor(private id: string) { super(); }

  capture(join: (before: string, text: string) => string) {
    return (text: string) => {
      if (drafts.get(this.id) === this) this.text = join(this.text, text);
    };
  }

  private value = $state("");
  private revision = 0;
  sending = $state(false);

  get text() {
    return this.value;
  }
  set text(value: string) {
    this.value = value;
    this.revision++;
  }

  async send(submit: (text: string, images: string[], sendId: string) => Promise<void>) {
    if (this.sending || this.blocked || (!this.text.trim() && !this.pending.length)) return false;
    const revision = this.revision;
    const images = this.snapshot(this.text);
    this.sending = true;
    try {
      await submit(this.text, images.ids, images.sendId);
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
