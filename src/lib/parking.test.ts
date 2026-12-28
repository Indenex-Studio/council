import { afterEach, expect, it, vi } from "vitest";
import { api, type Chat, type ChatView, type Item, type Parked, type ProjectChat, type Thread, type ThreadView } from "./api.svelte";
import { category, historyAround, sources, sourceRoute } from "./parking";
import { PAGE } from "./historyCache";

const worker = { id: "w", kind: "worker", project_id: "p", number: 1 } as Thread;
const coordinator = { ...worker, kind: "coordinator", id: "c" } as Thread;
const reviewer = { ...worker, kind: "reviewer", id: "r" } as Thread;
const group = { id: "g", title: "Group", project_id: "p", kind: "group", association_generation: 1 } as Chat;
const list = sources("p", [worker, coordinator, reviewer], [group]);
const w = list.get("thread:w")!;
const c = list.get("thread:c")!;
const g = list.get("chat:g")!;
const current = () => true;
const item = (id: string, thread_id = "w") => ({ id, thread_id, text: id, kind: "user", created_at: 3 }) as Item;
const view = (items: Item[], has_older = false) => ({ thread: worker, items, has_older }) as ThreadView;
const chat = { chat: group, messages: [{ id: "m", text: "note", chat_id: "g", label: "User" }], has_older: false } as ChatView;
afterEach(() => { vi.restoreAllMocks(); });

it("treats unrecognized and absent categories as legacy and ignores foreign sources", () => {
  expect(category({} as Parked)).toBe("legacy");
  expect(category({ category: "future" } as unknown as Parked)).toBe("legacy");
  expect(sources("other", [worker, coordinator], [group]).size).toBe(0);
});

it("widens positive timeline limits to find the exact message with earlier context", async () => {
  const all = Array.from({ length: PAGE * 2 }, (_, i) => item(String(i)));
  const read = vi.spyOn(api, "threadGet").mockImplementation(async (_, n) => view(all.slice(-n!), n! < all.length));
  const page = await historyAround(w, String(PAGE + 1), current);
  expect(read.mock.calls).toEqual([["w", PAGE], ["w", PAGE * 2]]);
  expect(page?.index).toBe(PAGE + 1);
  expect(page?.rows[page.index + 1].text).toBe(String(PAGE + 2));
});

it("stops paging on close and distinguishes incomplete history from a missing message", async () => {
  const read = vi.spyOn(api, "threadGet").mockResolvedValue(view([item("other")], true));
  const alive = vi.fn().mockReturnValueOnce(true).mockReturnValue(false);
  expect(await historyAround(w, "missing", alive)).toBeUndefined();
  expect(read).toHaveBeenCalledTimes(1);
  const searching = await historyAround(w, "missing", current);
  expect(searching).toMatchObject({ more: true, index: -1 });
  read.mockResolvedValue(view([item("other")]));
  expect(await historyAround(w, "missing", current, searching!.limit * 2)).toMatchObject({ more: false, index: -1 });
});

it("validates both project seats, item ownership and source seat", async () => {
  const page = { coordinator, reviewer, items: [item("question", "c"), item("answer", "r")], has_older: false } as ProjectChat;
  const read = vi.spyOn(api, "projectChat").mockResolvedValue(page);
  expect((await historyAround(c, "question", current))?.rows).toHaveLength(2);
  expect((await historyAround(c, "answer", current))?.index).toBe(-1);
  read.mockResolvedValue({ ...page, reviewer: { ...reviewer, project_id: "other" } });
  await expect(historyAround(c, "question", current)).rejects.toThrow();
  read.mockResolvedValue({ ...page, items: [item("question", "foreign")] });
  await expect(historyAround(c, "question", current)).rejects.toThrow();
});

it("refuses changed worker, project and row identities, including on navigation", async () => {
  const data = view([item("m")]);
  const read = vi.spyOn(api, "threadGet").mockResolvedValue({ ...data, thread: { ...worker, project_id: "x" } });
  await expect(sourceRoute(w)).rejects.toThrow();
  read.mockResolvedValue({ ...data, thread: { ...worker, id: "x" } });
  await expect(historyAround(w, "m", current)).rejects.toThrow();
  read.mockResolvedValue(view([item("m", "x")]));
  await expect(historyAround(w, "m", current)).rejects.toThrow();
});

it("reads a verified group and rejects foreign messages or an association change during the read", async () => {
  const info = vi.spyOn(api, "chatInfo").mockResolvedValue(group);
  const read = vi.spyOn(api, "chatGet").mockResolvedValue(chat);
  expect((await historyAround(g, "m", current))?.rows[0].text).toBe("note");
  info.mockResolvedValue({ ...group, association_generation: 3 });
  await expect(historyAround(g, "m", current)).rejects.toThrow();
  await expect(sourceRoute(g)).rejects.toThrow();
  info.mockResolvedValue(group);
  read.mockResolvedValue({ ...chat, chat: { ...group, project_id: "other" } });
  await expect(historyAround(g, "m", current)).rejects.toThrow();
  read.mockResolvedValue({ ...chat, messages: [{ ...chat.messages[0], chat_id: "other" }] });
  await expect(historyAround(g, "m", current)).rejects.toThrow();
});
