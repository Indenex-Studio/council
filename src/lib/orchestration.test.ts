import { expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { contextBase, decisionProblem, deniedBy, getRouting, policyProblem, previewRouting, setRouting, standardModel, standardPolicy, restrictedBase, usable, type Model } from "./orchestration";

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

// T497: a saved generic opus is validated and previewed as the backend routes it.
const opus: Model = { provider: "claude", account_id: "test", id: "claude-opus-5-6", available: true,
  efforts: ["medium", "high"], speeds: ["standard"] };
const older: Model = { ...opus, id: "claude-opus-5-5" };
const selected = (id: string) => ({ status: "selected", provider: "claude", model: id, effort: "medium", speed: "standard", reason: "test" }) as const;

it("names only the generic opus as the standard ID", () => {
  expect(["opus", "Opus", " OPUS ", "opus[1m]", "Opus[1M]"].map(standardModel)).toEqual(
    ["claude-opus-5-6", "claude-opus-5-6", "claude-opus-5-6", "claude-opus-5-6[1m]", "claude-opus-5-6[1m]"]);
  for (const kept of ["", "claude-opus-5-6", "claude-opus-5-5", "claude-opus-5-5[1m]", "opusplan", "sonnet", "sonnet[1m]", "haiku"]) {
    expect(standardModel(kept)).toBe(kept);
  }
  const typed = { model: "opus", preferred: ["opus"], fallbacks: ["sonnet"], denied: ["opus"], allowed: ["opus", "sonnet"],
    role_defaults: { worker: { model: "opus", effort: "high" }, reviewer: { effort: "medium" } } };
  expect(standardPolicy(typed)).toEqual({ model: opus.id, preferred: [opus.id], fallbacks: ["sonnet"], denied: ["opus", opus.id],
    allowed: ["opus", "sonnet", opus.id], role_defaults: { worker: { model: opus.id, effort: "high" }, reviewer: { effort: "medium" } } });
  expect(typed.model).toBe("opus");
  expect(standardPolicy(typed, "codex")).toBe(typed);
  expect(standardPolicy({ ...typed, provider: "codex" }).model).toBe("opus");
});

it("accepts a saved generic opus when the exact ID is confirmed, and only then", () => {
  for (const p of [{ model: "opus" }, { model: "opus", pinned: true }, { model: "Opus", effort: "high" }, { preferred: ["opus"] },
    { fallbacks: ["opus"] }, { role_defaults: { worker: { model: "opus", effort: "medium" } } }]) {
    expect(policyProblem(p, [opus, older], "claude")).toBe("");
    expect(policyProblem(p, [opus, older])).toBe("");
    // Unconfirmed, restricted or another version only: still refused.
    expect(policyProblem(p, [older], "claude")).toBeTruthy();
    expect(policyProblem(p, [{ ...opus, available: false }], "claude")).toBeTruthy();
    expect(policyProblem(p, [{ ...opus, paid: true }], "claude")).toBeTruthy();
  }
  expect(policyProblem({ model: "opus", effort: "max" }, [opus])).toBeTruthy();
  // A denial under either spelling conflicts with either spelling of the model.
  for (const denied of ["opus", opus.id]) {
    for (const id of ["opus", opus.id]) {
      expect(policyProblem({ model: id, denied: [denied] }, [opus, older])).toContain("denied");
    }
    expect(policyProblem({ model: older.id, pinned: true, denied: [denied] }, [opus, older])).toBe("");
  }
  // Explicit pins are validated exactly as typed.
  expect(policyProblem({ model: older.id, pinned: true }, [opus, older])).toBe("");
  expect(policyProblem({ model: older.id, pinned: true }, [opus])).toBeTruthy();
  // Codex has no generic Opus.
  expect(policyProblem({ model: "opus" }, [{ ...opus, provider: "codex" }], "codex")).toBeTruthy();
});

it("matches a preview of the exact ID to a generic request without hiding a real mismatch", () => {
  for (const explicit of [true, false]) {
    for (const p of [{ model: "opus", pinned: true }, { model: opus.id, pinned: true }]) {
      expect(decisionProblem(selected(opus.id), p, [opus, older], explicit)).toBe("");
      expect(decisionProblem(selected(older.id), p, [opus, older], explicit)).toBe("The preview did not select the requested model.");
    }
    expect(decisionProblem(selected(opus.id), { model: older.id, pinned: true }, [opus, older], explicit)).toBeTruthy();
    expect(decisionProblem(selected(opus.id), { denied: ["opus"] }, [opus, older], explicit)).toBe("The preview selected a denied model.");
    expect(decisionProblem(selected(opus.id), { allowed: ["opus"] }, [opus, older], explicit)).toBe("");
    expect(decisionProblem(selected(older.id), { allowed: ["opus"] }, [opus, older], explicit)).toBeTruthy();
  }
  expect(decisionProblem(selected(opus.id), { model: "opus" }, [older])).toBe("The selection is unverified for this account or effort.");
});

// T502: one eligibility rule for every picker, list and validation.
it("holds a [1m] variant to the denial or restriction of its base ID", () => {
  const wide: Model = { ...opus, id: "claude-opus-5-6[1m]" };
  expect(["claude-opus-5-6[1m]", "claude-opus-5-5[1M]", "claude-opus-5-6", "[1m]", ""].map(contextBase))
    .toEqual(["claude-opus-5-6", "claude-opus-5-5", undefined, undefined, undefined]);
  for (const denied of [["opus"], [opus.id]]) {
    expect([opus.id, wide.id, "opus", "opus[1m]"].map(id => deniedBy({ denied }, id))).toEqual([true, true, true, true]);
    expect([older.id, "claude-opus-5-5[1m]", "sonnet"].some(id => deniedBy({ denied }, id))).toBe(false);
    expect(policyProblem({ model: wide.id, pinned: true, denied }, [opus, wide])).toContain("denied");
    expect(decisionProblem(selected(wide.id), { denied }, [opus, wide], false)).toBe("The preview selected a denied model.");
  }
  expect([opus.id, wide.id].map(id => deniedBy({ denied: ["opus[1m]"] }, id))).toEqual([false, true]);
  expect(deniedBy({ denied: ["opus"] }, opus.id, "codex")).toBe(false);
  // Any letter case denies, as in the backend. Codex entries are compared as typed.
  expect([opus.id, wide.id, older.id].map(id => deniedBy({ denied: ["CLAUDE-OPUS-5-6"] }, id))).toEqual([true, true, false]);
  expect(deniedBy({ denied: ["GPT"] }, "gpt", "codex")).toBe(false);
  expect(deniedBy(undefined, opus.id) || deniedBy({}, opus.id)).toBe(false);

  const restricted: Partial<Model>[] = [{ paid: true }, { requires_credits: true }, { extra_usage: true }, { requires_extra_usage: true },
    { subscription_included: false }, { account_available: false }, { billing: "credits" }];
  for (const flag of restricted) {
    const rows = [{ ...opus, ...flag }, wide, older];
    expect(restrictedBase(wide, rows)).toBe(true);
    expect(usable(wide, rows)).toBe(false);
    expect(usable(older, rows)).toBe(true);
    expect(policyProblem({ model: wide.id, pinned: true }, rows)).toBeTruthy();
    expect(decisionProblem(selected(wide.id), { model: wide.id, pinned: true }, rows)).toBeTruthy();
    // Another account's restriction, or another version's, is not this variant's.
    expect(usable(wide, [{ ...opus, ...flag, account_id: "other" }, wide])).toBe(true);
    expect(usable(wide, [{ ...older, ...flag }, opus, wide])).toBe(true);
  }
  // An unconfirmed base is not a restriction, and a legitimate variant stays usable.
  expect(usable(wide, [{ ...opus, available: false }, wide])).toBe(true);
  expect(usable(wide, [opus, wide]) && usable(wide, [wide])).toBe(true);
  expect(policyProblem({ model: wide.id, pinned: true }, [opus, wide])).toBe("");
});
