import type { Item, Thread, ThreadEvent, ThreadView } from "./api.svelte";

// Keep only the latest value per changed field/item during one navigation.
// Deltas are already accumulated separately in the store's live streams.
export class OpeningThread {
  private patch: Partial<Thread> = {};
  private items = new Map<string, Item>();
  private added = new Set<string>();

  constructor(readonly id: string) {}

  record(e: ThreadEvent) {
    if (e.thread_id !== this.id) return;
    switch (e.kind) {
      case "item":
      case "item_updated":
        if (e.kind === "item") this.added.add(e.item.id);
        this.items.set(e.item.id, e.item);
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

  merge(view: ThreadView) {
    Object.assign(view.thread, this.patch);
    const status = this.patch.status;
    if (status && ["done", "failed", "stopped", "usage_limit"].includes(status)) view.running = false;
    if (status === "working" || status === "waiting_for_you") view.running = true;
    if (!this.items.size) return;

    // Snapshot and event delivery may overlap. Replace matching rows in
    // place, and never pull an updated older item into a bounded page.
    for (let i = 0; i < view.items.length; i++) {
      const id = view.items[i].id;
      const item = this.items.get(id);
      if (item) view.items[i] = item;
      this.added.delete(id);
    }
    for (const id of this.added) view.items.push(this.items.get(id)!);
  }
}
