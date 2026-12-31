// The last summary of each project's recent work. It is kept here, because the person pays for it: it goes on being
// written, and stays, while they look at another view.
import { api } from "../api.svelte";
import type { Summary } from "./plan";

interface Written {
  /** The time that is being summed up now, in minutes. 0 when nothing is. */
  busy: number;
  /** What `done` is about. */
  minutes: number;
  done: Summary | null;
  failed: string;
}
export const summaries: Record<string, Written> = $state({});

/** Only ever called from the button: it uses the person's account. */
export async function summarize(projectId: string, minutes: number) {
  if (summaries[projectId]?.busy) return;
  const old = summaries[projectId], w: Written = { minutes: old?.minutes ?? 0, done: old?.done ?? null, busy: minutes, failed: "" };
  summaries[projectId] = w;
  try { summaries[projectId] = { busy: 0, minutes, done: await api.designPlanSummary(projectId, minutes), failed: "" }; }
  catch (e) { summaries[projectId] = { ...w, busy: 0, failed: String(e) }; }
}
