// Things Escape closes one at a time, newest first, before App leaves Focus or closes a rail.
// App calls closeTopLayer from its window handler, so a component that handles Escape itself comes
// first by calling preventDefault. Handlers after App's never see an Escape that a layer used.

import { tick } from "svelte";

interface Layer {
  close: () => void;
  /** Gets the keyboard focus back after Escape. A function finds one that is drawn again on closing. */
  opener?: HTMLElement | null | (() => HTMLElement | null);
  /** The layer waits its turn while this is inert, such as behind a rail that covers it. */
  within?: HTMLElement;
  /** It hides the whole window, so nothing may open behind it. */
  covers?: boolean;
  /** True leaves this Escape to the control it was pressed in, such as an open select. */
  leave?: (e: KeyboardEvent) => boolean;
}

const stack: (Layer & { dialog?: Element })[] = [];
const topDialog = () => [...(globalThis.document?.querySelectorAll("dialog[open]") ?? [])].at(-1);

/** Returns the function that takes the layer off again, however it was closed. */
export function openLayer(layer: Layer): () => void {
  const entry = { ...layer, dialog: topDialog() };
  stack.push(entry);
  return () => {
    const i = stack.indexOf(entry);
    if (i >= 0) stack.splice(i, 1);
  };
}

/** True while something hides this part of the app, so a shortcut must not open anything in it. */
export const covered = (el?: HTMLElement) => !!topDialog() || !!el?.closest("[inert]") || stack.some(l => l.covers);

/**
 * True while a full-size image or a native dialog is in front, so the quick switcher would open unseen
 * behind it. A dialog that steps aside for the switcher has data-yields-to-switcher.
 */
export const modalOpen = () => topDialog()?.matches(":not([data-yields-to-switcher])") || stack.some(l => l.covers);

/** Returns true when a layer took this Escape, and App must not act on it. */
export function closeTopLayer(e: KeyboardEvent): boolean {
  // The open project picker is always on top and closes itself.
  if (e.key !== "Escape" || e.defaultPrevented || e.isComposing || document.querySelector("details.sidebar[open]")) return false;
  // The browser closes a dialog, unless the layer was opened inside it.
  const dialog = topDialog();
  const top = stack.filter(l => (!dialog || l.dialog === dialog) && !l.within?.closest("[inert]")).at(-1);
  if (!top) return false;
  if (top.leave?.(e)) return true;
  e.preventDefault();
  e.stopImmediatePropagation();
  top.close();
  void tick().then(() => {
    const opener = typeof top.opener === "function" ? top.opener() : top.opener;
    if (opener?.isConnected) opener.focus({ preventScroll: true });
  });
  return true;
}
