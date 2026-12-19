import { expect, it, vi } from "vitest";
import type { Project, ProjectChat, Thread } from "./api.svelte";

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
