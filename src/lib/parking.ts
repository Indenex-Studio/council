import { api, type Chat, type Item, type Parked, type Thread } from "./api.svelte";
import { PAGE } from "./historyCache";
import type { View } from "./state.svelte";

export function category(card: Parked) {
  return card.category === "mine" || card.category === "missed" ? card.category : "legacy";
}

// Only the project lists establish membership. In particular a missing worker
// is never evidence that the source was the coordinator.
export type Source = { id: string; project: string; title: string } & (
  | { kind: Thread["kind"] }
  | { kind: "group"; generation: number }
);

export function sources(project: string, threads: Thread[], groups: Chat[]) {
  const result = new Map<string, Source>();
  for (const t of threads) {
    if (t.project_id !== project) continue;
    const title = t.kind === "worker" ? `T${t.number} · ${t.title}` : "Project chat";
    result.set("thread:" + t.id, { project, id: t.id, kind: t.kind, title });
  }
  for (const g of groups) {
    if (g.project_id !== project || g.kind !== "group" || !Number.isSafeInteger(g.association_generation)) continue;
    result.set("chat:" + g.id, {
      project, id: g.id, kind: "group", generation: g.association_generation,
      title: g.title.replace(/^.*?: /, "") || "Group chat",
    });
  }
  return result;
}

export type Line = { id: string; owner: string; speaker: string; at: number; text: string };

function lines(items: Item[], seats: Thread[]) {
  const rows: Line[] = [];
  for (const item of items) {
    const seat = seats.find(t => t.id === item.thread_id);
    if (!seat) throw Error("Unexpected thread");
    if (item.kind !== "user" && item.kind !== "assistant") continue;
    const role = seat.kind === "coordinator" ? "Coordinator" : seat.kind === "reviewer" ? "Reviewer" : "Worker";
    // A seat can switch accounts. Attribute old replies to the label that
    // was saved with the message, not the account currently assigned.
    const assistant = item.label && item.label !== role ? role + " · " + item.label : role;
    const speaker = item.kind === "user" ? item.label || "User" : assistant;
    rows.push({ id: item.id, owner: seat.id, speaker, at: item.created_at, text: item.text });
  }
  return rows;
}

function verifyGroup(source: Extract<Source, { kind: "group" }>, chat: Chat) {
  if (chat.id !== source.id || chat.project_id !== source.project || chat.kind !== "group" ||
      chat.association_generation !== source.generation) throw Error("Group changed");
}

// Positive limits request timeline data only. Do not open a chat, mutate the
// shared timeline cache or fetch Git worktree metadata to read a card.
async function snapshot(source: Source, limit: number) {
  const { project, id, kind } = source;
  if (source.kind === "group") {
    // Creation attaches a project once. A subsequent move may mix different
    // projects' messages. chat_get does not expose per-message provenance.
    if (source.generation > 1) throw Error("Group moved");
    const view = await api.chatGet(id, limit);
    verifyGroup(source, view.chat);
    if (view.messages.some(m => m.chat_id !== id)) throw Error("Unexpected chat");
    return {
      rows: view.messages.map(m => ({
        id: m.id, owner: m.chat_id, speaker: m.label || m.speaker, at: m.created_at, text: m.text,
      })),
      more: view.has_older,
    };
  }
  if (source.kind === "worker") {
    const view = await api.threadGet(id, limit);
    const t = view.thread;
    if (t.id !== id || t.project_id !== project || t.kind !== kind) throw Error("Unexpected worker");
    return { rows: lines(view.items, [t]), more: view.has_older };
  }
  const view = await api.projectChat(project, limit);
  const seats = [view.coordinator, view.reviewer].filter((t): t is Thread => !!t);
  if (view[source.kind]?.id !== id || seats.some(t => t.project_id !== project) ||
      (view.coordinator && view.coordinator.kind !== "coordinator") || (view.reviewer && view.reviewer.kind !== "reviewer"))
    throw Error("Project seats changed");
  return { rows: lines(view.items, seats), more: view.has_older };
}

// Revalidate even explicit navigation. A relink can cross a board refresh.
export async function sourceRoute(source: Source): Promise<View> {
  const { project, id } = source;
  if (source.kind === "group") {
    verifyGroup(source, await api.chatInfo(id));
    return { kind: "project", id: project, section: "group", chat: id };
  }
  await snapshot(source, 1);
  return source.kind === "worker" ? { kind: "thread", id, projectId: project } :
    { kind: "project", id: project, section: "chat" };
}

export type HistoryPage = { rows: Line[]; index: number; more: boolean; limit: number };

// These APIs page from the newest end. Widen the window until we find the
// exact item plus context. Bound automatic reads for very old/missing items.
export async function historyAround(source: Source, item: string, current: () => boolean, limit = PAGE) {
  for (;;) {
    if (!current()) return;
    const { rows, more } = await snapshot(source, limit);
    if (!current()) return;
    const index = rows.findIndex(row => row.id === item && row.owner === source.id);
    if (!more || index >= 2 || limit >= 32 * PAGE) {
      if (source.kind === "group") verifyGroup(source, await api.chatInfo(source.id));
      return { rows, index, more, limit };
    }
    limit *= 2;
  }
}
