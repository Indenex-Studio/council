import type { PermissionGrant, Thread } from "./api.svelte";

type Scope = PermissionGrant["scope"];

// A pending or stale selection must never fall through to another role or directory.
export function grantScope(project: string, threadId: string, thread: Thread | undefined, coordinator: Scope | null): Scope {
  const empty: Scope = { project, role: "coordinator", device: "this", workspace: "" };
  if (!project) return empty;
  if (!threadId) {
    return coordinator?.project === project && coordinator.role === "coordinator"
      && coordinator.device === "this" && coordinator.workspace.startsWith("/") ? coordinator : empty;
  }
  if (!thread || thread.id !== threadId || thread.project_id !== project || thread.cloud
      || thread.kind === "coordinator" || !thread.worktree_path?.startsWith("/")) return empty;
  return { project, role: thread.kind, device: "this", workspace: thread.worktree_path };
}
