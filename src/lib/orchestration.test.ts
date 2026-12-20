import { expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { decisionProblem, getRouting, policyProblem, previewRouting, setRouting, type Model } from "./orchestration";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
const ipc = vi.mocked(invoke);
const model: Model = { provider: "codex", account_id: "test", id: "fixture", available: true,
  efforts: ["medium"], speeds: ["standard"] };

it("wraps each native command in one input, with no policy for an inherited preview", async () => {
  const scope = { scope: "agent", thread_id: "seat", project_id: "project", provider: "codex" } as const;
  const policy = { model: model.id, pinned: true };
  ipc.mockResolvedValue({ policy, models: [model], usage: [], agents: [] });
  await getRouting(scope);
  await setRouting(scope, policy);
  ipc.mockResolvedValueOnce({ status: "blocked", reason: "unavailable" });
  expect(await previewRouting(scope, "codex")).toMatchObject({ status: "blocked" });
  expect(ipc.mock.calls).toEqual([
    ["orchestration_get", { input: scope }],
    ["orchestration_set", { input: { ...scope, policy } }],
    ["orchestration_preview", { input: scope }],
  ]);
});

it("rejects invalid responses and wrong providers", async () => {
  ipc.mockResolvedValueOnce({ policy: { denied: "bad" }, models: [], usage: [], agents: [] });
  await expect(getRouting({ scope: "global" })).rejects.toThrow("Unsupported");
  ipc.mockResolvedValueOnce({ status: "selected", provider: "claude", reason: "wrong" });
  await expect(previewRouting({ scope: "global" }, "codex")).rejects.toThrow("Invalid");
});

it("never silently drops a stale option, denied model or unsupported effort", () => {
  expect(policyProblem({ model: model.id, effort: "medium" }, [model])).toBe("");
  for (const p of [{ pinned: true }, { preferred: ["unknown"] }, { speed: "fast" }, { effort: "high" },
    { model: model.id, denied: [model.id] }, { preferred: [model.id], fallbacks: [model.id] }]) {
    expect(policyProblem(p, [model])).toBeTruthy();
  }
  const decision = { status: "selected", provider: model.provider, model: model.id, effort: "medium", speed: "standard", reason: "test" } as const;
  expect(decisionProblem(decision, { model: "other" }, [model])).toBeTruthy();
  expect(decisionProblem(decision, {}, [{ ...model, available: false }])).toBeTruthy();
  expect(decisionProblem(decision, {}, [model])).toBe("");
});

it("rejects a same-provider switch response for a stale account", async () => {
  ipc.mockResolvedValueOnce({ status: "selected", account_id: "source", provider: "codex",
    model: model.id, effort: "medium", speed: "standard", reason: "stale" });
  await expect(previewRouting({ scope: "agent", thread_id: "worker" }, "codex",
    { model: model.id }, "destination")).rejects.toThrow("Invalid");
});
