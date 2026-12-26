// Sidebar: threads that need you or are working stay on top; the rest fold into groups (reviews,
// titles that start the same way, everything else).
import type { Thread } from "./api.svelte";
import { isSavedHistory } from "./codexHistory";

export interface ThreadGroup {
  key: string;
  label: string;
  threads: Thread[];
}

const ACTIVE = ["waiting_for_you", "failed", "usage_limit", "queued", "starting", "working", "cloud_pending"];
const RANK: Record<string, number> = { waiting_for_you: 0, failed: 1, usage_limit: 2, working: 3, starting: 4, cloud_pending: 4, queued: 5 };

const words = (t: string) => t.trim().split(/\s+/);
function commonPrefix(titles: string[]): string {
  const ws = titles.map(words);
  const out: string[] = [];
  for (let i = 0; ; i++) {
    const w = ws[0][i];
    if (!w || ws.some((x) => x[i]?.toLowerCase() !== w.toLowerCase()) || out.length >= 3) break;
    out.push(w);
  }
  return out.join(" ").replace(/[\s·:–—-]+$/, "");
}

/** A thread's title inside its group, without the start the group's label already says. */
export function titleIn(title: string, label: string): string {
  if (!label || !title.toLowerCase().startsWith(label.toLowerCase())) return title;
  const rest = title.slice(label.length);
  return (/^[\s·:–—-]/.test(rest) && rest.replace(/^[\s·:–—-]+/, "")) || title;
}

export function groupThreads(list: Thread[]): { active: Thread[]; groups: ThreadGroup[] } {
  // A cloud review that lost its connection keeps its last status, but nothing is happening in it.
  const isActive = (t: Thread) => ACTIVE.includes(t.status) && !isSavedHistory(t);
  const active = list.filter(isActive).sort((a, b) => (RANK[a.status] ?? 9) - (RANK[b.status] ?? 9));
  const rest = list.filter((t) => !isActive(t));
  const groups: ThreadGroup[] = [];
  const reviews = rest.filter((t) => t.profile === "read_only" || t.kind === "reviewer");
  const work = rest.filter((t) => !reviews.includes(t));
  const byFirst = new Map<string, Thread[]>();
  for (const t of work) {
    const k = (words(t.title)[0] ?? "").toLowerCase().replace(/[^a-z0-9#]/g, "");
    byFirst.set(k, [...(byFirst.get(k) ?? []), t]);
  }
  const other: Thread[] = [];
  for (const [k, ts] of byFirst) {
    if (ts.length >= 2 && k) groups.push({ key: "p:" + k, label: commonPrefix(ts.map((t) => t.title)) || k, threads: ts });
    else other.push(...ts);
  }
  groups.sort((a, b) => b.threads.length - a.threads.length);
  if (reviews.length) groups.unshift({ key: "reviews", label: "Reviews & research", threads: reviews });
  if (other.length) groups.push({ key: "other", label: groups.length ? "Other" : "Threads", threads: other });
  return { active, groups };
}
