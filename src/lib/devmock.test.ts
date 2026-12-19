import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Board, Chat, ChatView, IndexData, Decision, Item, KnowledgeEntry, Parked, Visual, Project, ProjectChat, Thread, ThreadView } from "./api.svelte";

it.each(["Hearthwood", "Council"])("updates only %s by project ID", async (name) => {
  vi.resetModules();
  const { mockInvoke } = await import("./devmock");
  const before = structuredClone(await mockInvoke<Project[]>("projects_list"));
  const target = before.find((p) => p.name === name)!;
  const other = before.find((p) => p.id !== target.id)!;
  const project = { ...target, instructions: "Edited instructions" };
  const result = await mockInvoke<Project>("project_update", { id: target.id, project });
  expect(result).toEqual({ ...project, updated_at: expect.any(Number) });
  const after = await mockInvoke<Project[]>("projects_list");
  expect(after.find((p) => p.id === target.id)).toEqual(result);
  expect(after.find((p) => p.id === other.id)).toEqual(other);
});

it("rejects an unknown project ID", async () => {
  const { mockInvoke } = await import("./devmock");
  await expect(mockInvoke("project_update", { id: "missing", project: {} })).rejects.toThrow("Project not found");
});

it("keeps Hearthwood's seats, messages, decisions and workers out of Council", async () => {
  vi.resetModules();
  const { mockInvoke } = await import("./devmock");
  const chat = (projectId: string) => mockInvoke<ProjectChat>("project_chat", { projectId });
  const threads = (projectId: string) => mockInvoke<Thread[]>("threads_list", { projectId });
  const hearthwood = await chat("p1");
  expect(hearthwood.coordinator?.project_id).toBe("p1");
  expect(hearthwood.reviewer?.project_id).toBe("p1");
  expect(hearthwood.items.length).toBeGreaterThan(0);
  expect(hearthwood.decisions.map((d) => d.project_id)).toEqual(["p1"]);
  expect(await threads("p1")).toHaveLength(2);
  expect(await chat("p2")).toEqual({
    coordinator: null, reviewer: null, coordinator_running: false, reviewer_running: false, items: [], decisions: [],
  });
  expect(await threads("p2")).toEqual([]);
  await expect(chat("missing")).rejects.toThrow("Project not found");
});

async function freshMock() {
  vi.resetModules();
  return (await import("./devmock")).mockInvoke;
}

it("seeds groups from only their own project and keeps posts and artifacts separate", async () => {
  const invoke = await freshMock();
  const start = (projectId: string) => invoke<string>("project_group_start", { projectId });
  const read = (id: string) => invoke<ChatView>("chat_get", { id });
  const existing = await invoke<Chat[]>("project_group_chats", { projectId: "p1" });
  const [hw, co] = await Promise.all([start("p1"), start("p2")]);
  const [first, second] = await Promise.all([read(hw), read(co)]);
  expect(first.chat.title).toContain("Hearthwood");
  expect(first.messages.some((m) => m.text.includes("login bug"))).toBe(true);
  expect(second.chat.title).toContain("Council");
  expect(second.messages.map((m) => m.speaker)).toEqual(["system"]);
  expect(JSON.stringify(second)).not.toMatch(/Hearthwood|bridge|login bug|terrain/);
  expect(second.seats.every((s) => s.chat_id === co)).toBe(true);
  await invoke("group_post", { chatId: co, text: "Council only" });
  const message = (await read(co)).messages.at(-1)!;
  expect(message.text).toBe("Council only");
  expect(await read(hw)).toEqual(first);
  const artifact = await invoke("artifact_create", { req: { message_id: message.id, kind: "html", title: "Council", content: "test" } });
  expect(await invoke("artifacts_list", { projectId: "p2" })).toEqual([artifact]);
  expect(await invoke("artifacts_list", { projectId: "p1" })).toEqual([]);
  await invoke("chat_delete", { id: co });
  expect(await invoke("project_group_chats", { projectId: "p1" })).toEqual([first.chat, ...existing]);
  expect(await invoke("project_group_chats", { projectId: "p2" })).toEqual([]);
});

it("keeps project knowledge, citations, filters and edits separate", async () => {
  const invoke = await freshMock();
  const p1 = { projectId: "p1" }, p2 = { projectId: "p2" };
  const before = structuredClone(await invoke("knowledge_list", p1));
  expect(before).toHaveLength(8);
  expect(await invoke("knowledge_overview", p2)).toEqual({ counts: [], docs: [], recent: [] });
  expect(await invoke("knowledge_ask", p2)).toMatchObject({ sources: [] });
  expect(await invoke("knowledge_list", { ...p2, file: "README.md" })).toEqual([]);
  const entry = { project_id: "p2", kind: "note", title: "Updater", body: "Studio" };
  const saved = await invoke<KnowledgeEntry>("knowledge_save", { entry });
  expect(saved.project_id).toBe("p2");
  const id = saved.id;
  await invoke("knowledge_update", { id, title: "Endpoint", body: "Releases", tags: [], pinned: true });
  expect(await invoke("knowledge_overview", p2)).toMatchObject({ counts: [["note", 1]], recent: [{ id, pinned: true }] });
  expect(await invoke("knowledge_search", { ...p2, query: "Releases" })).toMatchObject([{ id }]);
  expect(await invoke("knowledge_ask", p2)).toMatchObject({ sources: [{ id, title: "Endpoint" }] });
  await expect(invoke("knowledge_delete", { id, ...p1 })).rejects.toThrow();
  await invoke("knowledge_delete", { id });
  expect(await invoke("knowledge_list", p2)).toEqual([]);
  expect(await invoke("knowledge_list", p1)).toEqual(before);
});

it("isolates parking and visual additions, edits, thread filters and deletions", async () => {
  const invoke = await freshMock();
  const p1 = { projectId: "p1" }, p2 = { projectId: "p2" };
  const snapshot = async () => structuredClone(await Promise.all([invoke("parked_list", p1), invoke("visuals_list", p1)]));
  const before = await snapshot();
  for (const rows of before) expect(rows).toHaveLength(3);
  expect(await invoke("visuals_list", { ...p1, threadId: "t2" })).toHaveLength(2);
  const card = await invoke<Parked>("parked_add", { ...p2, title: "Review", detail: "" });
  const visual = await invoke<Visual>("visual_upload", { ...p2, name: "icon.png", caption: "Council", kind: "concept" });
  await invoke("parked_update", { id: card.id, title: "Updated", detail: "", status: "next" });
  expect(await invoke("parked_list", p2)).toMatchObject([{ project_id: "p2", title: "Updated" }]);
  expect(await invoke("visuals_list", p2)).toEqual([visual]);
  expect(await invoke("visuals_list", { ...p2, threadId: "t2" })).toEqual([]);
  await invoke("visual_delete", { id: visual.id });
  await invoke("parked_delete", { id: card.id });
  expect(await invoke("visuals_list", p2)).toEqual([]);
  expect(await invoke("parked_list", p2)).toEqual([]);
  expect(await snapshot()).toEqual(before);
});

it("scopes files, index metadata, boards and issue lookups", async () => {
  const invoke = await freshMock();
  const p1 = { projectId: "p1" }, p2 = { projectId: "p2" };
  const name = "design.md";
  expect(await invoke("files_list", p2)).toEqual([]);
  await invoke("file_upload", { ...p2, name, base64: btoa("Council") });
  expect(await invoke("file_read", { ...p2, name })).toMatchObject({ content: "Council" });
  await invoke("file_delete", { ...p2, name });
  await expect(invoke("file_read", { ...p2, name })).rejects.toThrow();
  expect(await invoke("file_read", { ...p1, name })).toMatchObject({ content: expect.stringContaining("Design") });
  expect(await invoke("index_list", { filter: { project_id: "p2" } })).toEqual({ items: [], categories: [], tags: [], unindexed: 0 });
  expect(await invoke("github_issues", p2)).toEqual([]);
  const board = await invoke<Board>("board_get", p1);
  const { id, status, number } = board.cards[0];
  await expect(invoke("board_set_status", { ...p2, itemId: id, column: "Done" })).rejects.toThrow();
  await expect(invoke("github_issue", { ...p2, number })).rejects.toThrow();
  expect((await invoke<Board>("board_get", p1)).cards[0].status).toBe(status);
});

it("rejects unknown IDs and cross-project links without changing existing records", async () => {
  const invoke = await freshMock();
  const commands = ["knowledge_list", "parked_list", "visuals_list", "project_group_chats"];
  const snapshot = async () => structuredClone(await Promise.all(commands.map((cmd) => invoke(cmd, { projectId: "p1" }))));
  const before = await snapshot();
  await Promise.all([...commands, "project_group_start", "parked_add", "visual_upload", "threads_list"].map((cmd) =>
    expect(invoke(cmd, { projectId: "missing" })).rejects.toThrow("Project not found")));
  await Promise.all(["knowledge_delete", "parked_delete", "visual_delete", "chat_delete", "group_post"].map((cmd) =>
    expect(invoke(cmd, { id: "missing", chatId: "missing" })).rejects.toThrow()));
  await expect(invoke("knowledge_save", { entry: { project_id: "missing" } })).rejects.toThrow("Project not found");
  await expect(invoke("parked_add", { projectId: "p2", sourceKind: "thread", sourceId: "t1" })).rejects.toThrow();
  expect(await snapshot()).toEqual(before);
});

it("does not share mutable project settings across records or calls", async () => {
  const invoke = await freshMock();
  const [hw, co] = await invoke<Project[]>("projects_list");
  co.worker_tools.knowledge_paths.push("council-only");
  expect(hw.worker_tools.knowledge_paths).toEqual([]);
  expect(await invoke("project_get", { id: co.id })).toMatchObject({ worker_tools: { knowledge_paths: [] } });
  await invoke("project_update", { id: co.id, project: co });
  co.worker_tools.knowledge_paths.push("unsaved");
  expect(await invoke("project_get", { id: co.id })).toMatchObject({ worker_tools: { knowledge_paths: ["council-only"] } });
  expect(await invoke("project_get", { id: hw.id })).toEqual(hw);
});

describe("preview reference validation and event isolation", () => {
  let mock: typeof import("./devmock");

  beforeEach(async () => {
    vi.resetModules();
    mock = await import("./devmock");
    vi.useFakeTimers();
    vi.stubGlobal("window", globalThis);
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  function invoke<T>(cmd: string, args: Record<string, unknown> = {}) {
    const pending = mock.mockInvoke<T>(cmd, args);
    vi.advanceTimersByTime(150);
    return pending;
  }

  async function group(projectId: string) {
    const id = await invoke<string>("project_group_start", { projectId });
    return invoke<ChatView>("chat_get", { id });
  }

  it("requires the requested project to match an explicit scope", async () => {
    await expect(invoke("project_get", { id: "p1", projectId: "p2" })).rejects.toThrow("Project not found");
    expect(await invoke("project_get", { id: "p2", projectId: "p2" })).toMatchObject({ name: "Council" });
    expect(await invoke("project_get", { id: "p1" })).toMatchObject({ name: "Hearthwood" });
  });

  it("parks only messages from the specified chat, even within the same project", async () => {
    const target = await group("p2");
    const other = await group("p2");
    const foreign = await group("p1");
    const args = { projectId: "p2", title: "Idea", detail: "", sourceKind: "chat", sourceId: target.chat.id };
    for (const sourceItem of [other.messages[0].id, foreign.messages[0].id, "missing"]) {
      await expect(invoke("parked_add", { ...args, sourceItem })).rejects.toThrow("Message not found");
    }
    expect(await invoke("parked_list", { projectId: "p2" })).toEqual([]);
    const sourceItem = target.messages[0].id;
    expect(await invoke("parked_add", { ...args, sourceItem })).toMatchObject({ source_item: sourceItem });
  });

  it("requires a parked thread item to belong to its exact thread", async () => {
    const args = { projectId: "p1", title: "Idea", detail: "", sourceKind: "thread", sourceItem: "i1" };
    const before = await invoke("parked_list", { projectId: "p1" });
    await expect(invoke("parked_add", { ...args, sourceId: "t2" })).rejects.toThrow("Item not found");
    await expect(invoke("parked_add", args)).rejects.toThrow("Source not found");
    expect(await invoke("parked_list", { projectId: "p1" })).toEqual(before);
    expect(await invoke("parked_add", { ...args, sourceId: "t1" })).toMatchObject({ source_item: "i1" });
    expect(await invoke("parked_add", { ...args, sourceId: "r1", sourceItem: "c5" })).toMatchObject({ source_item: "c5" });
  });

  it("validates every Ask account before creating a chat or extending an existing one", async () => {
    const existing = await invoke("chats_recent");
    const invalid = { prompt: "Must not persist", accountIds: ["a1", "missing"] };
    await expect(invoke("ask_send", invalid)).rejects.toThrow();
    expect(await invoke("chats_recent")).toEqual(existing);
    const { chat_id: id } = await invoke<{ chat_id: string }>("ask_send", { prompt: "Hello", accountIds: ["a3"] });
    await vi.runAllTimersAsync();
    const before = await invoke<ChatView>("chat_get", { id });
    expect(before.messages).toHaveLength(2);
    await expect(invoke("ask_send", { ...invalid, chatId: id })).rejects.toThrow();
    expect(await invoke("chat_get", { id })).toEqual(before);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("rejects foreign group seats before starting and runs only the selected seat", async () => {
    const target = await group("p2");
    const foreign = await group("p1");
    const id = target.chat.id;
    const events = vi.fn();
    mock.mockListen("group-state", events);
    const run = (only: string) => invoke("group_run", { chatId: id, rounds: 2, only });
    await expect(run(foreign.seats[0].id)).rejects.toThrow("Seat not found");
    expect(events).not.toHaveBeenCalled();
    expect(await invoke("chat_get", { id })).toEqual(target);
    const selected = target.seats[1].id;
    await run(selected);
    await vi.runAllTimersAsync();
    const after = await invoke<ChatView>("chat_get", { id });
    expect(after.messages.slice(target.messages.length).map((m) => m.seat_id)).toEqual([selected, selected]);
    expect(after.running_group).toBe(false);
  });

  it("gives each listener its own snapshot of decisions and thread items", async () => {
    const observed = vi.fn();
    mock.mockListen("decision", (payload) => {
      const { decision } = payload as { decision: Decision };
      decision.project_id = "p2";
      decision.options.length = 0;
    });
    mock.mockListen("decision", observed);
    await invoke("decision_answer", { id: "d1", answer: "Wiki" });
    const expected = { project_id: "p1", options: ["Wiki", "docs/ folder"], answer: "Wiki" };
    expect(observed).toHaveBeenCalledWith({ decision: expect.objectContaining(expected) });
    expect(await invoke("project_chat", { projectId: "p1" })).toMatchObject({ decisions: [expected] });
    expect(await invoke("project_chat", { projectId: "p2" })).toMatchObject({ decisions: [] });
    mock.mockListen("thread-event", (payload) => {
      const { item } = payload as { item?: Item };
      if (item) item.thread_id = "t2";
    });
    await invoke("thread_answer", { id: "t1", itemId: "i6", allow: true });
    const thread = await invoke<ThreadView>("thread_get", { id: "t1" });
    expect(thread.items.find((i) => i.id === "i6")).toMatchObject({ status: "approved", thread_id: "t1" });
  });

  const readChat = (id: string) => invoke<ChatView>("chat_get", { id });
  async function ask(...accountIds: string[]) {
    const { chat_id } = await invoke<{ chat_id: string }>("ask_send", { prompt: "Hello", accountIds });
    return chat_id;
  }

  it("lists only unlinked chats globally and allows only groups to change projects", async () => {
    const recent = await invoke<Chat[]>("chats_recent");
    const groups = await invoke<Chat[]>("project_group_chats", { projectId: "p1" });
    const id = await ask("a1", "a3");
    await vi.runAllTimersAsync();
    const before = await readChat(id);
    const { chat } = await group("p2");
    const link = (chatId: string, projectId: string | null) => invoke("chat_set_project", { chatId, projectId });
    await expect(link(id, "p1")).rejects.toThrow("Only group chats");
    await expect(link(id, null)).rejects.toThrow("Only group chats");
    expect(await readChat(id)).toEqual(before);
    expect(await invoke("chats_recent")).toEqual([before.chat, ...recent]);
    await link(chat.id, null);
    expect(await invoke("chats_recent")).toEqual([{ ...chat, project_id: null }, before.chat, ...recent]);
    expect(await invoke("project_group_chats", { projectId: "p2" })).toEqual([]);
    await link(chat.id, "p1");
    await expect(link(chat.id, "unknown")).rejects.toThrow();
    expect(await invoke("project_group_chats", { projectId: "p1" })).toEqual([{ ...chat, project_id: "p1" }, ...groups]);
    expect(await invoke("chats_recent")).toEqual([before.chat, ...recent]);
  });

  it("opens seeded index chats and follows link changes", async () => {
    const topics = async () => (await invoke<IndexData>("index_list", { filter: {} })).items.filter((t) => t.source_kind === "chat");
    const seeded = await topics();
    expect(seeded.map((t) => t.open_as)).toEqual(["ask", "group"]);
    for (const t of seeded) {
      const view = await readChat(t.source_id);
      expect(view.chat).toMatchObject({ kind: t.open_as, title: t.source_label, project_id: t.project_id });
      expect(view.messages[0].text).toBe(t.title);
      expect(view.seats).toHaveLength(2);
    }
    const chatId = seeded[1].source_id;
    await invoke("chat_set_project", { chatId, projectId: "p2" });
    expect((await topics())[1]).toMatchObject({ project_id: "p2", project_name: "Council" });
    await invoke("chat_delete", { id: chatId });
    expect((await topics())[1].open_as).toBe("none");
  });

  it.each(["p2", null, "delete"])("detaches old project sources on chat change to %s", async (destination) => {
    const chatId = "c2";
    const projectId = "p1";
    const sourceItem = (await readChat(chatId)).messages[0].id;
    const card = await invoke<Parked>("parked_add", { projectId, title: "Keep", detail: "", sourceKind: "chat", sourceId: chatId, sourceItem });
    const note = await invoke<KnowledgeEntry>("knowledge_save", { entry: {
      project_id: projectId, kind: "note", title: "Keep", body: "Original", source_kind: "chat", source_id: chatId,
    } });
    await invoke("artifact_create", { req: { title: "Saved", kind: "md", content: "Original", message_id: sourceItem } });
    const cards = () => invoke<Parked[]>("parked_list", { projectId });
    await invoke("chat_set_project", { chatId, projectId });
    await expect(invoke("chat_set_project", { chatId, projectId: "missing" })).rejects.toThrow();
    expect((await cards())[0]).toMatchObject({ id: card.id, source_id: chatId, source_item: sourceItem });
    if (destination === "delete") await invoke("chat_delete", { id: chatId });
    else await invoke("chat_set_project", { chatId, projectId: destination });
    await expect(invoke("parked_add", { projectId, sourceKind: "chat", sourceId: chatId, sourceItem, title: "Late" })).rejects.toThrow();
    const detached = { project_id: projectId, source_kind: null, source_id: null };
    expect((await cards())[0]).toMatchObject({ ...detached, id: card.id, title: "Keep", source_item: null });
    expect(await invoke("knowledge_get", { id: note.id, projectId })).toMatchObject({ ...detached, body: "Original" });
    expect(await invoke("artifacts_list", { projectId })).toMatchObject([{ title: "Saved", chat_id: null, source_id: null }]);
    expect(await invoke("artifacts_list", { projectId: null })).toEqual([]);
    await expect(invoke("artifact_create", { req: {
      title: "Stale", kind: "md", content: "Private", message_id: sourceItem, expected_source: { project_id: "p1" },
    } })).rejects.toThrow();
    expect(await invoke("artifacts_list")).toEqual([]);
    for (const cmd of ["parked_list", "knowledge_list", "artifacts_list"]) {
      expect(await invoke(cmd, { projectId: "p2" })).toEqual([]);
    }
  });

  it("moves the group receiving a post to the top of each applicable list", async () => {
    const older = (await group("p2")).chat.id;
    const newer = (await group("p2")).chat.id;
    const groups = () => invoke<Chat[]>("project_group_chats", { projectId: "p2" });
    expect((await groups())[0].id).toBe(newer);
    await invoke("group_post", { chatId: older, text: "New message" });
    expect((await groups())[0].id).toBe(older);
    for (const chatId of [older, newer]) await invoke("chat_set_project", { chatId, projectId: null });
    await invoke("group_post", { chatId: newer, text: "Updated" });
    expect((await invoke<Chat[]>("chats_recent"))[0].id).toBe(newer);
  });

  it("limits recent chats to the newest 30 unlinked conversations", async () => {
    const ids = [];
    for (let i = 0; i < 31; i++) ids.push(await ask("a1"));
    await group("p1");
    const recent = await invoke<{ id: string }[]>("chats_recent");
    expect(recent.map((chat) => chat.id)).toEqual(ids.reverse().slice(0, 30));
  });

  it("requires two distinct project group participants before storing anything", async () => {
    const projectId = "p2";
    const start = (accountIds: string[]) => invoke<string>("project_group_start", { projectId, accountIds });
    await expect(start(["a1"])).rejects.toThrow("two seats");
    await expect(start(["a1", "a1"])).rejects.toThrow("two seats");
    await expect(start(["a1", "missing"])).rejects.toThrow();
    expect(await invoke("project_group_chats", { projectId })).toEqual([]);
    const chat = await readChat(await start(["a1", "a1", "a3"]));
    expect(chat.seats.map((s) => s.account_id)).toEqual(["a1", "a3"]);
  });

  it("does not convert a single Ask seat even after multiple replies", async () => {
    const chatId = await ask("a1", "a1");
    await vi.runAllTimersAsync();
    const before = await readChat(chatId);
    await expect(invoke("group_start", { chatId })).rejects.toThrow("two seats");
    expect(await readChat(chatId)).toEqual(before);
  });

  it("waits for Ask replies and converts the chat exactly once", async () => {
    const chatId = await ask("a1", "a3");
    const convert = () => invoke("group_start", { chatId });
    await expect(convert()).rejects.toThrow("Wait");
    expect((await readChat(chatId)).chat.kind).toBe("ask");
    await vi.runAllTimersAsync();
    const changed = vi.fn();
    mock.mockListen("chat-event", changed);
    await convert();
    const converted = await readChat(chatId);
    expect(converted.seats.filter((s) => s.role === "group").map((s) => s.account_id)).toEqual(["a1", "a3"]);
    expect(converted.messages.filter((m) => m.speaker === "system")).toHaveLength(1);
    await convert();
    expect(changed).toHaveBeenCalledTimes(1);
    expect(await readChat(chatId)).toEqual(converted);
    await expect(invoke("reply_retry", { messageId: converted.messages[1].id })).rejects.toThrow("Only Ask");
  });

  it.each([true, false])("answers only an open approval on its owning thread once (allow=%s)", async (allow) => {
    const events = vi.fn();
    mock.mockListen("thread-event", events);
    const read = () => invoke<ThreadView>("thread_get", { id: "t1" });
    const before = await read();
    await expect(invoke("thread_answer", { id: "t1", itemId: "i1", allow })).rejects.toThrow();
    await expect(invoke("thread_answer", { id: "t2", itemId: "i6", allow })).rejects.toThrow();
    expect(await read()).toEqual(before);
    expect(events).not.toHaveBeenCalled();
    const request = { id: "t1", itemId: "i6", remember: true };
    await invoke("thread_answer", { ...request, allow });
    await expect(invoke("thread_answer", { ...request, allow: !allow })).rejects.toThrow();
    expect((await read()).items.find((i) => i.id === "i6")?.status).toBe(allow ? "approved_for_thread" : "denied");
    expect(events.mock.calls.map(([event]) => event.kind)).toEqual(["item_updated", "status"]);
    expect(events).toHaveBeenLastCalledWith({ kind: "status", thread_id: "t1", status: "working", error: null });
    expect((await read()).thread.status).toBe("working");
    expect(await invoke("workers_list")).toContainEqual(expect.objectContaining({
      thread: expect.objectContaining({ id: "t1", status: "working" }), running: true,
    }));
  });

  it("fails a retry when the original seat's account has been removed", async () => {
    const id = await ask("a1");
    await vi.runAllTimersAsync();
    const reply = (await readChat(id)).messages[1];
    await invoke("account_remove", { id: "a1" });
    const events = vi.fn();
    mock.mockListen("chat-event", events);
    await invoke("reply_retry", { messageId: reply.id });
    await vi.runAllTimersAsync();
    expect((await readChat(id)).messages[1]).toMatchObject({
      id: reply.id, text: "", status: "failed", elapsed_ms: null, error: expect.stringContaining("account was removed"),
    });
    expect(events.mock.calls.map(([event]) => event.kind)).toEqual(["changed", "finished"]);
    await expect(invoke("reply_stop", { messageId: reply.id })).rejects.toThrow();
  });

  it("times each stopped or completed retry from that attempt while keeping the original timestamp", async () => {
    const id = await ask("a1");
    await vi.runAllTimersAsync();
    const reply = (await readChat(id)).messages[1];
    const target = { messageId: reply.id };
    vi.advanceTimersByTime(60_000);
    await invoke("reply_retry", target);
    const started = performance.now();
    await invoke("reply_stop", target);
    const stopped = performance.now() - started;
    expect((await readChat(id)).messages[1]).toMatchObject({ created_at: reply.created_at, elapsed_ms: stopped });
    vi.advanceTimersByTime(60_000);
    await invoke("reply_retry", target);
    const restarted = performance.now();
    await vi.runAllTimersAsync();
    const elapsed = performance.now() - restarted;
    expect((await readChat(id)).messages[1]).toMatchObject({ status: "done", created_at: reply.created_at, elapsed_ms: elapsed });
  });

  it("stops a running reply once and retries only the inactive Ask seat", async () => {
    const id = await ask("a1");
    const [prompt, reply] = (await readChat(id)).messages;
    const target = { messageId: reply.id };
    await expect(invoke("reply_retry", target)).rejects.toThrow("still running");
    await invoke("reply_stop", target);
    const stopped = await readChat(id);
    expect(stopped.messages[1].status).toBe("stopped");
    await expect(invoke("reply_stop", target)).rejects.toThrow();
    await expect(invoke("reply_stop", { messageId: prompt.id })).rejects.toThrow();
    await expect(invoke("reply_retry", { messageId: prompt.id })).rejects.toThrow("Only Ask");
    expect(await readChat(id)).toEqual(stopped);
    await invoke("reply_retry", target);
    expect((await readChat(id)).messages[1]).toMatchObject({
      id: reply.id, created_at: reply.created_at, status: "running", elapsed_ms: null, error: null, text: "",
    });
    await vi.runAllTimersAsync();
    await expect(invoke("reply_stop", target)).rejects.toThrow();
    expect((await readChat(id)).messages[1].status).toBe("done");
  });

  it("removes completed usage-limit timers and resets errors on retry", async () => {
    const id = await ask("a2");
    await vi.runAllTimersAsync();
    const reply = (await readChat(id)).messages[1];
    expect(reply.status).toBe("usage_limit");
    await expect(invoke("reply_stop", { messageId: reply.id })).rejects.toThrow();
    await invoke("reply_retry", { messageId: reply.id });
    expect((await readChat(id)).messages[1]).toMatchObject({ status: "running", error: null, elapsed_ms: null });
  });

  it("protects group history and stops summaries independently of the active round", async () => {
    const initial = await group("p1");
    const chatId = initial.chat.id;
    for (const m of initial.messages) {
      await expect(invoke("reply_retry", { messageId: m.id })).rejects.toThrow("Only Ask");
      await expect(invoke("reply_stop", { messageId: m.id })).rejects.toThrow();
    }
    expect(await readChat(chatId)).toEqual(initial);
    await invoke("group_summarize", { chatId, accountId: "a1" });
    const summary = (await readChat(chatId)).messages.at(-1)!;
    await invoke("group_run", { chatId, rounds: 2 });
    await invoke("reply_stop", { messageId: summary.id });
    const active = await readChat(chatId);
    expect(active.running_group).toBe(true);
    expect(active.messages.at(-2)?.status).toBe("stopped");
    await invoke("reply_stop", { messageId: active.messages.at(-1)!.id });
    await vi.runAllTimersAsync();
    const stopped = await readChat(chatId);
    expect(stopped.running_group).toBe(false);
    expect(stopped.messages).toHaveLength(initial.messages.length + 2);
    expect(stopped.messages.at(-1)?.status).toBe("stopped");
  });
});
