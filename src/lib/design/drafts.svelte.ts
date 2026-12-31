// Unsaved text in the plan. It outlives its form, so that a link from the left bar, another view or another page of Council
// never drops it. Only saving and Cancel do, or closing Council.

export interface DocDraft { title: string; text: string; /** The version it started from. */ base: number }
export class Drafts<T extends object> {
  private all = $state<Record<string, { now: T; was: string }>>({});
  start(key: string, now: T): T { this.all[key] = { now, was: JSON.stringify(now) }; return this.all[key].now; }
  get(key: string): T | null { return this.all[key]?.now ?? null; }
  changed(key: string): boolean { const d = this.all[key]; return !!d && JSON.stringify(d.now) !== d.was; }
  /** `sent` was saved. What was written since then stays, now as a change to what was saved, which may have a key of its own.
   *  `held` is the draft it was saved from. Another one that took its key meanwhile is left alone, and the answer is false. */
  saved(key: string, held: T, sent: T, to = key, more: Partial<T> = {}): boolean {
    const d = this.all[key];
    if (!d || d.now !== held) return false;
    this.drop(key);
    if (JSON.stringify(d.now) !== JSON.stringify(sent)) this.all[to] = { now: { ...d.now, ...more }, was: JSON.stringify({ ...sent, ...more }) };
    return true;
  }
  drop(key: string) { delete this.all[key]; }
  /** The form is closed. What nobody touched isn't worth keeping. */
  leave(key: string) { if (!this.changed(key)) this.drop(key); }
  /** What is unsaved in a project, without the project in the key. */
  unsaved(projectId: string): [string, T][] {
    return Object.keys(this.all).filter(k => k.startsWith(projectId + "/") && this.changed(k)).map(k => [k.slice(projectId.length + 1), this.all[k].now]);
  }
}
export const docDrafts = new Drafts<DocDraft>();
