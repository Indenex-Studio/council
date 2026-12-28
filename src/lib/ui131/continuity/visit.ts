// How a chat component joins continuity. Call while it initialises, in one keyed by conversation.
import { onDestroy } from "svelte";
import { app } from "../../state.svelte";
import { enter, jumpTo, type Place, type Visit } from "./index";

/** `enter`, plus a message that a page asked for with `app.focusItem` just before it changed the view. */
export function arrive(place: Place): Visit {
  const item = app.focusItem;
  if (item) {
    app.focusItem = null;
    jumpTo(place, item);
  }
  return enter(place);
}

export function visitHere(place: Place): Visit {
  const visit = arrive(place);
  onDestroy(() => visit.leave());
  return visit;
}
