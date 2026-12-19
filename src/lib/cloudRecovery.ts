import type { Thread } from "./api.svelte";

type Launch = Pick<Thread, "cloud" | "session_id" | "cloud_attempt" | "start_branch" | "start_sha">;

export function cloudRecovery(t?: Launch) {
  if (!t?.cloud || t.session_id) return null;
  const pin = t.start_sha ?? "";
  if (!t.start_branch?.trim() || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(pin) || /^0+$/.test(pin)) {
    return {
      retryAttempt: null,
      guidance: "Council has no session ID or complete starting revision for this task. Check Codex for the original task and review any work on its GitHub branch. If no task is running, use Instructions to copy the task into a new worker and choose its starting branch.",
    };
  }
  if (!t.cloud_attempt) return null;
  return { retryAttempt: t.cloud_attempt, guidance: "Cloud launch unconfirmed. Check Codex before retrying." };
}
