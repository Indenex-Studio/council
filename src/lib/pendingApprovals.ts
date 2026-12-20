// Which worker requests the project-wide list may offer, and whether one is
// still exactly the request the user selected.
import type { BackendKind, Item, Thread, ThreadView, WorkerRow } from "./api.svelte";

/** A plain copy of one request. Later events and reads never change it. */
export interface PendingApproval {
  /** Run and content included, so a selection never carries over to a different request. */
  key: string;
  projectId: string;
  threadId: string;
  generation: number;
  accountId: string | null;
  itemId: string;
  /** Everything the user was shown, to detect a replaced request. */
  content: string;
  number: number;
  title: string;
  backend: BackendKind;
  account: string;
  branch: string | null;
  worktree: string | null;
  reason: string;
  command: string;
  /** The rest of the request's input, as JSON. */
  details: string;
}

/** A local worker of this project whose process is waiting for an answer. */
export function waiting(t: Thread, running: boolean, projectId: string): boolean {
  return t.project_id === projectId && t.kind === "worker" && !t.cloud && running &&
    t.status === "waiting_for_you" && t.generation !== undefined;
}

// Only shell commands. Requests that carry a network or permission grant, Claude
// commands that turn the sandbox off, and anything that names a privilege tool
// keep their own review. A Codex commandExecution request can itself ask to run
// outside the sandbox and is still offered: its reason, full command and
// remaining input are shown, and it is never preselected.
// A false match only means the request is answered in its worker instead.
const PRIVILEGED = /(^|[^\w.-])(sudo|su|doas|pkexec|run0)(?![\w.-])/;
export function batchable(item: Item): boolean {
  const input = item.data?.input;
  const command = input?.command;
  if (typeof command !== "string" || !command.trim() || PRIVILEGED.test(command)) return false;
  if (item.label === "Bash") return !input.dangerouslyDisableSandbox;
  return item.label === "commandExecution" && input.networkApprovalContext == null && input.additionalPermissions == null;
}

const content = (i: Item) => JSON.stringify([i.label, i.text, i.ref, i.data]);
const open = (i: Item, threadId: string) => i.thread_id === threadId && i.kind === "approval" && i.status === "open";

/** The open requests in a fresh read of one worker, and how many need their own review. */
export function openRequests(row: WorkerRow, view: ThreadView, projectId: string): { list: PendingApproval[]; other: number } {
  const t = view.thread;
  if (t.id !== row.thread.id || !waiting(t, view.running, projectId)) return { list: [], other: 0 };
  const all = view.items.filter(i => open(i, t.id));
  const list = all.filter(batchable).map((i): PendingApproval => {
    const { command, ...rest } = i.data.input;
    return Object.freeze({
      key: JSON.stringify([t.id, t.generation, t.account_id, i.id, content(i)]),
      projectId, threadId: t.id, generation: t.generation!, accountId: t.account_id, itemId: i.id, content: content(i),
      number: t.number, title: t.title, backend: t.backend,
      // The row may predate an account switch. Never show the wrong name.
      account: row.thread.account_id === t.account_id ? row.account_name : "another account",
      branch: t.branch, worktree: t.worktree_path, reason: i.text, command,
      details: Object.keys(rest).length ? JSON.stringify(rest, null, 2) : "",
    });
  });
  return { list, other: all.length - list.length };
}

/** Why a selected request must not be answered any more, or null if it is unchanged. */
export function changed(p: PendingApproval, view: ThreadView): string | null {
  const t = view.thread;
  if (t.id !== p.threadId || t.project_id !== p.projectId) return "it no longer belongs to this project";
  if (t.generation !== p.generation || t.account_id !== p.accountId) return "the worker was restarted or switched";
  const item = view.items.find(i => i.id === p.itemId);
  if (!item || !open(item, p.threadId)) return "it was already answered or has expired";
  if (!waiting(t, view.running, p.projectId)) return "the worker is no longer waiting";
  if (content(item) !== p.content || !batchable(item)) return "the request changed";
  return null;
}
