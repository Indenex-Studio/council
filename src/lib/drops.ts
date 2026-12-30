import { api, inTauri, onEvent } from "./api.svelte";
import { projects } from "./projects.svelte";

const TYPES: Record<string, string> = { png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", webp: "image/webp", gif: "image/gif" };
const typeOf = (name: string) => TYPES[name.split(".").pop()!.toLowerCase()] ?? "";

/**
 * In the desktop app the page gets every drag event of a dropped file except the drop itself
 * (see `src-tauri/src/drops.rs`). This sends that one, with the files, to where they were let go, so
 * anything that takes a drop in a browser takes it here too.
 */
export function takeDrops() {
  if (!inTauri) return;
  let over: EventTarget | null = null;
  window.addEventListener("dragover", e => { over = e.target; }, true);
  void onEvent<{ drop: number; names: string[] }>("files-dropped", async ({ drop, names }) => {
    const target = over;
    over = null;
    if (!(target instanceof Node) || !target.isConnected) return;
    const files: File[] = [];
    const problems: string[] = [];
    for (const [index, name] of names.entries()) {
      try {
        files.push(new File([await api.droppedFile(drop, index)], name, { type: typeOf(name) }));
      } catch (e) {
        problems.push(String(e));
      }
    }
    if (files.length) {
      const event = new Event("drop", { bubbles: true, cancelable: true });
      Object.defineProperty(event, "dataTransfer", { value: { files, items: [], types: ["Files"], getData: () => "" } });
      target.dispatchEvent(event);
    }
    if (problems.length) projects.error = problems.join(" ");
  });
}
