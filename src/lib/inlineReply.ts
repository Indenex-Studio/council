import { tick } from "svelte";

export interface Quote { id: string; label: string; excerpt: string }
export interface ReplyTarget { id: string; revision: string }
export type Preview = Quote & ReplyTarget;
export interface Source { id: string; label: string; text: string; reply_source?: Preview | null }

export function snapshot(m: Source): Quote {
  return {
    id: m.id,
    label: Array.from(m.label.trim().slice(0, 160)).slice(0, 80).join(""),
    excerpt: Array.from(m.text.trim().slice(0, 640)).slice(0, 320).join("") || "[Image]",
  };
}

// The timeline owns pagination. Its reveal callback loads all older history
// (the same operation used for Index jumps). Main currently supplies all rows.
type Reveal = () => unknown;
const timelines = new WeakMap<HTMLElement, Reveal>();
export function registerTimeline(root: HTMLElement, reveal: Reveal) {
  timelines.set(root, reveal);
  return () => { timelines.delete(root); };
}

export async function jumpToQuote(root: HTMLElement, id: string) {
  const reveal = timelines.get(root);
  const find = () => Array.from(root.querySelectorAll<HTMLElement>("[data-item]")).find(el => el.dataset.item === id);
  root.dispatchEvent(new Event("unpin"));
  let target = find();
  if (!target && reveal) {
    await reveal();
    await tick();
    if (timelines.get(root) !== reveal) return false;
    target = find();
  }
  if (!target) return false;
  target.scrollIntoView({ block: "center" });
  target.classList.add("flash");
  setTimeout(() => target.classList.remove("flash"), 2200);
  return true;
}
