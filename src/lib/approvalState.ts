import { SvelteSet } from "svelte/reactivity";
import type { Item } from "./api.svelte";

// A late timeline fetch must never re-enable a dead CLI request.
export class ApprovalState {
  private expired = new SvelteSet<string>();

  update(item: Item) {
    if (item.kind === "approval" && item.status === "expired") this.expired.add(item.id);
  }

  // Apply terminal states to snapshots too. The chat and thread can both
  // cache the same item, and their asynchronous refreshes can finish late.
  reconcile(items: Item[]) {
    for (const item of items) {
      if (item.kind !== "approval") continue;
      this.update(item);
      if (this.expired.has(item.id)) item.status = "expired";
    }
  }

  status(item: Item) {
    return this.expired.has(item.id) ? "expired" : item.status;
  }

  open(item: Item) {
    return item.kind === "approval" && this.status(item) === "open";
  }
}
