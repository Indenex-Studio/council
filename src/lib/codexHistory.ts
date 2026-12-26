import type { Item, Thread } from "./api.svelte";

export function isCodexHistory(t?: Thread): boolean {
  return !!t && t.kind === "worker" && t.cloud && t.backend === "codex" && t.profile === "read_only";
}

/** History only: nothing runs or waits here any more. A review whose launch made no Codex task has
    no history, and a working one is over only once Council has lost its stream. */
export function isSavedHistory(t: Thread): boolean {
  if (!isCodexHistory(t) || ["queued", "starting"].includes(t.status)) return false;
  if (t.status !== "working") return !!t.session_id || ["idle", "done"].includes(t.status);
  const m = t.cloud_monitor;
  return !!m && (m.passive || (m.disconnected === true && m.state !== "connecting" && m.state !== "busy"));
}

export function lastCodexTurn(t: Thread): string {
  switch (t.cloud_monitor?.state) {
    case "completed": return "Last recorded turn completed";
    case "failed": return "Last recorded turn failed";
    default: return "Last turn outcome unknown";
  }
}

export function canAcknowledgeHistory(t: Thread, item: Item): boolean {
  return isCodexHistory(t) && !!t.cloud_monitor?.passive && !!t.session_id && !!t.account_id &&
    ["stopped", "idle", "failed", "usage_limit"].includes(t.status) &&
    item.thread_id === t.id && item.kind === "user" && item.status === "cloud_uncertain" &&
    item.data?.session === t.session_id && item.data?.account === t.account_id && item.data?.env === t.cloud_env;
}
