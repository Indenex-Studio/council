import { expect, it } from "vitest";
import { mockInvoke } from "./devmock";
import { grantScope } from "./grantScope";
import type { PermissionGrant, Project, Thread } from "./api.svelte";

it("uses the coordinator files directory supplied by the backend for GitHub-only projects", async () => {
  const project = await mockInvoke<Project>("project_create", {project: {repo_path: null, github_repo: "X/H"}});
  const seat = await mockInvoke<PermissionGrant["scope"]>("coordinator_grant_scope", {projectId: project.id});
  expect(grantScope(project.id, "", undefined, seat)).toEqual({
    project: project.id, device: "this", role: "coordinator",
    workspace: `/home/user/.local/share/council/projects/${project.id}/files`,
  });
  expect(grantScope(project.id, "missing-worker", undefined, seat).workspace).toBe("");
  expect(grantScope("another", "", undefined, seat).workspace).toBe("");
});

it("refuses stale, remote and mismatched workspace responses", () => {
  const seat = {project: "p", role: "coordinator", device: "this", workspace: "/repo"} as const;
  expect(grantScope("p", "", undefined, seat)).toEqual(seat);
  expect(grantScope("p", "", undefined, null).workspace).toBe("");
  expect(grantScope("p", "", undefined, {...seat, role: "worker"}).workspace).toBe("");
  expect(grantScope("p", "", undefined, {...seat, device: "other"}).workspace).toBe("");
  const worker = {id: "w", project_id: "p", kind: "worker", worktree_path: "/work", cloud: false} as Thread;
  expect(grantScope("p", "w", worker, seat).workspace).toBe("/work");
  expect(grantScope("p", "w", {...worker, cloud: true}, seat).workspace).toBe("");
  expect(grantScope("q", "w", worker, seat).workspace).toBe("");
});
