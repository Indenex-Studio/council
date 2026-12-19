import { onForget } from "./historyCache";

// One composer per project in this window. A keyed remount must see pending
// sends and uploads, but a later edit (even identical text) is a new draft.
class ProjectDraft {
  constructor(private id: string) {}

  capture(join: (before: string, text: string) => string) {
    return (text: string) => {
      if (drafts.get(this.id) === this) this.text = join(this.text, text);
    };
  }

  private value = $state("");
  private revision = 0;
  pending = $state<{ id: string; url: string }[]>([]);
  adding = $state(0);
  sending = $state(false);

  get text() {
    return this.value;
  }
  set text(value: string) {
    this.value = value;
    this.revision++;
  }

  async send(submit: (text: string, images: string[]) => Promise<void>) {
    if (this.sending || this.adding || (!this.text.trim() && !this.pending.length)) return false;
    const revision = this.revision;
    const images = new Set(this.pending);
    this.sending = true;
    try {
      await submit(this.text, [...images].map(image => image.id));
      if (this.revision === revision) this.text = "";
      this.pending = this.pending.filter(image => !images.has(image));
      return true;
    } finally {
      this.sending = false;
    }
  }
}

const drafts = new Map<string, ProjectDraft>();
onForget(removal => {
  if (!removal) drafts.clear();
  else if (removal.kind === "project") drafts.delete(removal.id);
});
export function projectDraft(id: string) {
  let draft = drafts.get(id);
  if (!draft) {
    draft = new ProjectDraft(id);
    drafts.set(id, draft);
  }
  return draft;
}
