import { expect, it, vi } from "vitest";
import type { Board, ChatView, KnowledgeEntry, Parked, Visual, Project, ProjectChat, Thread } from "./api.svelte";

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
  expect(await invoke("project_group_chats", { projectId: "p1" })).toEqual([first.chat]);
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
