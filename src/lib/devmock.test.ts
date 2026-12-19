import { expect, it, vi } from "vitest";
import type { Project } from "./api.svelte";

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
