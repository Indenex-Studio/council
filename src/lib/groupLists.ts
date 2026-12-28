import type { Chat } from "./api.svelte";
import { onForget } from "./historyCache";

type Read = { excluded: Set<string>; done: Promise<Chat[]>; again: boolean };
const reads = new Map<string, Read>();
// Ignore duplicate and out-of-order notifications while both cached lists
// may be empty. Eviction falls back to the generation on the cached row.
const generations = new Map<string, { event: number; read: number }>();
function association(chat: string) {
  const known = generations.get(chat) ?? { event: -1, read: -1 };
  // Reinserting keeps the map in order of use.
  generations.delete(chat);
  generations.set(chat, known);
  if (generations.size > 128) generations.delete(generations.keys().next().value!);
  return known;
}
/** Note the association a chat was read with. False when a newer one is known already. */
export function associationRead(chat: string, generation?: number) {
  if (generation === undefined) return true;
  const known = association(chat);
  if (generation < Math.max(known.event, known.read)) return false;
  known.read = generation;
  return true;
}
const queued = new Map<string, ReturnType<typeof setTimeout>>();

onForget(removal => {
  if (removal?.kind === "chat") {
    generations.delete(removal.id);
    for (const read of reads.values()) read.excluded.add(removal.id);
  } else if (removal?.kind === "project") {
    reads.delete(removal.id);
    clearTimeout(queued.get(removal.id));
    queued.delete(removal.id);
  } else if (!removal) {
    reads.clear();
    generations.clear();
    for (const timer of queued.values()) clearTimeout(timer);
    queued.clear();
  }
});

// All list consumers share one in-flight request per project. If an external
// relink crosses the request, never hand its stale result to the project store.
export function readGroupList(id: string, fetch: () => Promise<Chat[]>) {
  clearTimeout(queued.get(id));
  queued.delete(id);
  const active = reads.get(id);
  if (active) {
    active.again = true;
    return active.done;
  }
  const read: Read = { excluded: new Set(), again: false, done: Promise.resolve([]) };
  reads.set(id, read);
  read.done = (async () => {
    try {
      for (;;) {
        read.again = false;
        let groups: Chat[] = [];
        try {
          groups = await fetch();
        } catch (error) {
          // An older failure cannot consume a relink queued during its read.
          if (!read.again) throw error;
        }
        if (reads.get(id) !== read) throw Error("Group list invalidated");
        if (!read.again) return groups.filter(g => g.project_id === id && !read.excluded.has(g.id));
        await new Promise(resolve => setTimeout(resolve, 150));
        if (reads.get(id) !== read) throw Error("Group list invalidated");
      }
    } finally {
      if (reads.get(id) === read) reads.delete(id);
    }
  })();
  return read.done;
}

export type Relink = {
  chat_id: string; previous_project_id?: string | null; project_id: string | null; association_generation?: number;
};

export function refreshLinkedGroups(e: Relink, lists: Record<string, Chat[]>, reload: (id: string) => void) {
  const generation = e.association_generation;
  if (generation !== undefined) {
    // A read can overtake its own event, which still has to update the lists. An older event can't.
    const known = association(e.chat_id);
    if (known.event >= generation || known.read > generation) return false;
    known.event = generation;
  }
  const affected = new Set([e.previous_project_id, e.project_id]);
  for (const [id, groups] of Object.entries(lists)) {
    const row = groups.find(g => g.id === e.chat_id);
    if (!row) continue;
    if (generation !== undefined && row.association_generation > generation) return false;
    affected.add(id);
    if (id !== e.project_id) lists[id] = groups.filter(g => g.id !== e.chat_id);
  }
  // Older senders may omit the previous project. Exclude a moved row from
  // any pending response even if its originating list has never been shown.
  for (const [id, read] of reads) {
    if (id !== e.project_id) read.excluded.add(e.chat_id);
    else read.excluded.delete(e.chat_id);
  }
  for (const id of affected) {
    if (!id) continue;
    const active = reads.get(id);
    if (active) active.again = true;
    else if (lists[id] && !queued.has(id)) {
      queued.set(id, setTimeout(() => {
        queued.delete(id);
        reload(id);
      }, 150));
    }
  }
  return true;
}
