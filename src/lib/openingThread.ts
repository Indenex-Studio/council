import type { Item, Thread, ThreadEvent, ThreadView } from "./api.svelte";

// An approval pauses the turn. Its partial reply belongs to the same
// stream when the user answers, even across a remount.
export function endsReply(e: ThreadEvent) {
  return (e.kind === "item" && e.item.kind === "assistant") ||
    (e.kind === "status" && !["working", "starting", "waiting_for_you"].includes(e.status));
}

// Keep only the latest value per changed field/item during one navigation.
// Deltas are already accumulated separately in the store's live streams.
export class OpeningThread {
  private running?: boolean;
  needsWorktreeCheck = false;
  missingMessage?: string;
  reconnectMessage?: string;
  private patch: Partial<Thread> = {};
  private added = new Map<string, Item>();
  private updates = new Map<string, Item>();

  constructor(readonly id: string) {}

  record(e: ThreadEvent) {
    if (e.thread_id !== this.id) return;
    // Git state is sampled before history. Coalesce all completions in
    // this read and discard a prior generation's check on a restart.
    if (e.kind === "process") this.needsWorktreeCheck = !e.running;
    else if (endsReply(e)) this.needsWorktreeCheck = true;
    switch (e.kind) {
      case "pr":
        this.patch.pr_url = e.url;
        break;
      case "item":
        if (!this.added.has(e.item.id)) this.added.set(e.item.id, e.item);
        break;
      case "item_updated":
        this.updates.set(e.item.id, e.item);
        break;
      case "process":
        this.running = e.running;
        break;
      case "status":
        this.patch.status = e.status;
        this.patch.error = e.error ?? null;
        break;
      case "activity":
        this.patch.last_activity = e.text;
        break;
      case "plan":
        this.patch.plan = e.plan;
        break;
    }
  }

  // Only a status event received during this read can invalidate its
  // process snapshot. A stored failure alone requires no extra request.
  get needsLivenessCheck() {
    return this.running === undefined && (this.patch.status === "failed" || this.patch.status === "usage_limit");
  }

  merge(view: ThreadView) {
    Object.assign(view.thread, this.patch);
    if (this.patch.pr_url && !view.thread.cloud) this.needsWorktreeCheck = true;
    const status = this.patch.status;
    // A failed or rate-limited turn can leave the CLI alive. In those
    // cases display the snapshot until the registry check completes.
    if (status === "done" || status === "stopped") view.running = false;
    if (status === "working" || status === "waiting_for_you") view.running = true;

    // A registry notification during this visit supersedes the snapshot
    // and any inference from the turn status.
    if (this.running !== undefined) view.running = this.running;

    // Index the raw snapshot once, before Svelte proxies it. A creation
    // cannot supersede a persisted row or an explicit update.
    const positions = new Map<string, number>();
    for (let i = 0; i < view.items.length; i++) positions.set(view.items[i].id, i);
    for (const [id, item] of this.added) {
      if (positions.has(id)) continue;
      positions.set(id, view.items.length);
      view.items.push(item);
    }
    for (const [id, item] of this.updates) {
      const i = positions.get(id);
      // An update alone must not pull an older item into a bounded page.
      if (i !== undefined) view.items[i] = item;
    }
    return positions;
  }
}
