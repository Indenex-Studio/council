import { chat } from "../chat.svelte";
import { projects } from "../projects.svelte";
import { streamExpiry, type WorkItem } from "./work";

// Use the app clock. Reproject only when a stream crosses its quiet limit,
// even if there hasn't been another change to the worker store.
const deadlines = $derived(projects.workers.flatMap(({ thread }) => {
  const at = streamExpiry(thread);
  return at ? [at] : [];
}).sort((a, b) => a - b));
const expiredAt = $derived.by(() => {
  const now = chat.now;
  let start = 0, end = deadlines.length;
  while (start < end) {
    const mid = Math.floor((start + end) / 2);
    if (deadlines[mid] <= now) start = mid + 1;
    else end = mid;
  }
  return deadlines[start - 1] ?? 0;
});
export const observationTime = () => Math.max(Date.now(), expiredAt);

// The workspace and pane are siblings. Lend the pane the existing projection
// only while mounted. No cached snapshot, dashboard request or timer here.
interface ActiveWorkspace {
  projectId: string;
  readonly byId: ReadonlyMap<string, WorkItem>;
}
let current = $state.raw<ActiveWorkspace | null>(null);
export function shareWorkspace(view: ActiveWorkspace) {
  current = view;
  return () => { if (current === view) current = null; };
}
export function activeRows(projectId: string) {
  return current?.projectId === projectId ? current.byId : null;
}
