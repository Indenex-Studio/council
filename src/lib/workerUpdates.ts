import type { Item } from "./api.svelte";
import { groupItems, type Block } from "./toolrun";

// Only heartbeat.rs's verified push with autopilot.rs's automatic review notice.
// The other suffix asks for confirmation. Any new or ambiguous wording stays visible.
const push = /^(\[Council\] Claude web thread [1-9]\d{0,6} pushed )([A-Za-z0-9_./][A-Za-z0-9_./-]*) at ([0-9a-fA-F]{40})(\. Council starts an independent review once the session marks its last commit finished, or when the branch stays unchanged for a while\.)$/;

export function workerUpdate(item: Item, coordinatorId?: string) {
  if (item.kind !== "note" || item.label !== "Council" || !coordinatorId || item.thread_id !== coordinatorId ||
      item.status != null || item.data != null || item.ref != null || !(item.created_at > 0) || !Number.isFinite(new Date(item.created_at).getTime())) return;
  const match = push.exec(item.text);
  if (!match || match[2].includes("..")) return;
  const [, prefix, branch, revision, detail] = match;
  return { item, prefix, branch, revision, detail };
}

export type WorkerUpdate = NonNullable<ReturnType<typeof workerUpdate>>;
type ProjectBlock = Block & { updates?: WorkerUpdate[] };

// Reuse a disclosure's DOM key across both live appends and prepends from
// history. Only the previous render's IDs are needed, never the message text.
export function projectBlocks() {
  let serial = 0;
  let keys = new Map<string, string>();
  return (items: Item[], coordinatorId?: string): ProjectBlock[] => {
    const result: ProjectBlock[] = [];
    const next = new Map<string, string>();
    const used = new Set<string>();
    let batch: WorkerUpdate[] = [];
    let day = "";
    function flush() {
      if (!batch.length) return;
      let id: string | undefined;
      for (const { item } of batch) {
        const existing = keys.get(item.id);
        if (existing && !used.has(existing)) {
          id = existing;
          break;
        }
      }
      id ??= "updates:" + ++serial;
      used.add(id);
      for (const { item } of batch) next.set(item.id, id);
      result.push({ id, item: batch[0].item, updates: batch });
      batch = [];
    }
    for (const block of groupItems(items)) {
      const update = block.item && workerUpdate(block.item, coordinatorId);
      if (!update) {
        flush();
        result.push(block);
        continue;
      }
      const date = new Date(update.item.created_at).toDateString();
      if (day !== date) flush();
      day = date;
      batch.push(update);
    }
    flush();
    keys = next;
    return result;
  };
}
