import { SvelteSet } from "svelte/reactivity";
import type { Item } from "./api.svelte";

// A late timeline fetch must never re-enable a dead CLI request.
export class ApprovalState {
  private expired = new SvelteSet<string>();

  update(item: Item) {
    if (item.kind === "approval" && item.status === "expired") this.expired.add(item.id);
  }

  status(item: Item) {
    return this.expired.has(item.id) ? "expired" : item.status;
  }

  open(item: Item) {
    return item.kind === "approval" && this.status(item) === "open";
  }
}
