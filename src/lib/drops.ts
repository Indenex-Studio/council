import { api, inTauri } from "./api.svelte";
import { appliedZoom } from "./state.svelte";

const TYPES: Record<string, string> = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", gif: "image/gif" };
const typeOf = (name: string) => TYPES[name.split(".").pop()!.toLowerCase()] ?? "";

export type Dropped = { drop: number; names: string[]; links: boolean; at: [number, number] };

/**
 * In the desktop app the page gets every drag event of a dropped file except the drop itself
 * (see `src-tauri/src/drops.rs`). This sends that one, with the files, to where they were let go, so
 * anything that takes a drop in a browser takes it here too. `zoom` is the page's, 1 for 100%.
 */
export async function passOn({ drop, names, links, at }: Dropped, zoom: number) {
  // Not the last element dragged over: a frame or another window doesn't tell this page about a drag.
  const target = document.elementFromPoint(at[0] / zoom, at[1] / zoom);
  if (!target) return;
  const files: File[] = [];
  const problems = links ? ["Only files can be dropped here. Copy and paste a link instead."] : [];
  for (const [index, name] of names.entries()) {
    try {
      files.push(new File([await api.droppedFile(drop, index)], name, { type: typeOf(name) }));
    } catch (e) {
      problems.push(`${e}.`);
    }
  }
  const event = new Event("drop", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "dataTransfer", { value: { files, items: [], types: ["Files"], getData: () => "", problem: problems.join(" ") } });
  target.dispatchEvent(event);
}

export function takeDrops() {
  if (!inTauri) return;
  // This window's own: a pop-out's drops aren't for the main window.
  void import("@tauri-apps/api/webview").then(({ getCurrentWebview }) =>
    getCurrentWebview().listen<Dropped>("files-dropped", e => passOn(e.payload, appliedZoom() / 100)));
}
