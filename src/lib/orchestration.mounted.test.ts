// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import { app } from "./state.svelte";
import { api, type Project } from "./api.svelte";
import RoutingPanel from "./RoutingPanel.svelte";
import NewThread from "../views/NewThread.svelte";
import type { Model, Snapshot } from "./orchestration";

vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
vi.mock("./orchestration", async original => ({
  ...await original<typeof import("./orchestration")>(), nativeRouting: true,
}));

const ipc = vi.mocked(invoke);
const target = document.createElement("main");
const model: Model = { id: "fixture-a", provider: "codex", account_id: "first", available: true,
  speeds: ["standard"], efforts: ["medium", "high"] };
const data: Snapshot = {
  policy: {}, usage: [], agents: [],
  models: [model, { ...model, id: "fixture-b", account_id: "second", efforts: ["low"] },
    { ...model, id: "unavailable", available: false }, { ...model, id: "credits", requires_credits: true },
    { ...model, id: "unknown", verified: false }, { ...model, id: "fable-disabled" }],
};
const project = { id: "project", default_worker_accounts: ["first"], github_repo: "test/repo",
  worker_tools: { cloud_default: false } } as Project;
let component: ReturnType<typeof mount>;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
const button = (text: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === text)!;
const select = (label: string) => [...target.querySelectorAll("select")].find(s =>
  s.getAttribute("aria-label") === label || s.closest("label")?.textContent.trim().startsWith(label))!;
function change(label: string, value: string) {
  const field = select(label);
  field.value = value;
  field.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
}
function openWorker(destination = project) {
  component = mount(NewThread, { target, props: { project: destination } });
  flushSync();
  for (const id of ["#tt", "#tk"]) {
    const field = target.querySelector<HTMLInputElement>(id)!;
    field.value = "fixture";
    field.dispatchEvent(new Event("input", { bubbles: true }));
  }
}
function account(index: number) {
  target.querySelectorAll<HTMLInputElement>('[name="acct"]')[index].click();
  flushSync();
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { resolve, promise };
}

beforeEach(() => {
  document.body.append(target);
  ipc.mockReset().mockImplementation(async (cmd, args) => {
    if (cmd !== "orchestration_preview") return data;
    const input = (args as { input: { account_id: string; provider: string; cloud?: boolean;
      policy?: { model?: string; effort?: string }; task?: { visual?: boolean } } }).input;
    const id = input.policy?.model ?? (input.task?.visual ? fallback.id : undefined);
    const destination = { account_id: input.account_id, provider: input.provider };
    return id ? { ...selected, ...destination, model: id, effort: input.cloud ? null : input.policy?.effort ?? "high" }
      : { ...unverified, ...destination };
  });
  app.accounts = ["first", "second"].map(id => ({ id, name: id, kind: "codex", folder: null }));
});
afterEach(async () => {
  await unmount(component);
  target.remove();
  app.view = { kind: "ask" };
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  app.accounts = [];
  app.accountStatus = {};
});

it("isolates late same-provider account reads and previews and clears the prior selection", async () => {
  const old = deferred<Snapshot>();
  ipc.mockReturnValueOnce(old.promise);
  openWorker();
  account(1);
  await settle();
  old.resolve({ ...data, models: [model] });
  await settle();
  expect(select("Model").textContent).toContain("fixture-b");
  expect(select("Model").textContent).not.toContain("fixture-a");
  change("Model", "fixture-b");
  change("Effort", "low");
  await settle();
  const preview = deferred<unknown>();
  ipc.mockReturnValueOnce(preview.promise);
  button("Preview route").click();
  account(0);
  await settle();
  preview.resolve({ status: "blocked", reason: "stale preview" });
  await settle();
  expect(target.textContent).not.toContain("stale preview");
  expect(select("Model").value).toBe("");
  expect(select("Effort").value).toBe("");
  expect(button("Start worker").disabled).toBe(false);
});

it("blocks unverified, paid and unsupported options, including cloud effort and preview substitutions", async () => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  openWorker();
  await settle();
  expect([...select("Model").options].filter(o => !o.disabled).map(o => o.value)).toEqual(["", model.id]);
  change("Model", model.id);
  change("Effort", "high");
  target.querySelectorAll<HTMLInputElement>('[name="where"]')[0].click();
  await settle();
  button("Start worker").click();
  expect(create).not.toHaveBeenCalled();
  expect(target.textContent).toContain("cannot override effort");
  target.querySelectorAll<HTMLInputElement>('[name="where"]')[1].click();
  await settle();
  ipc.mockResolvedValueOnce({ status: "selected", model: "fixture-b", effort: "high",
    speed: "standard", provider: "codex", reason: "substituted" });
  button("Preview route").click();
  await settle();
  expect(target.textContent).toContain("did not select the requested model");
  button("Start worker").click();
  expect(create).not.toHaveBeenCalled();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: {
    scope: "project", project_id: "project", provider: "codex", account_id: "first", cloud: false, policy: { model: model.id, effort: "high" },
  } });
});

it("preserves the old default launch and submits only explicit local overrides", async () => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  openWorker();
  await settle();
  button("Start worker").click();
  await settle();
  expect(create.mock.calls[0][0].model).toBeNull();
  expect(create.mock.calls[0][0]).not.toHaveProperty("effort");
  change("Model", model.id);
  change("Effort", "medium");
  await settle();
  button("Start worker").click();
  await settle();
  expect(create.mock.calls[1][0]).toMatchObject({ account_id: "first", model: model.id, effort: "medium", cloud: false });
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: expect.objectContaining({
    account_id: "first", policy: { model: model.id, effort: "medium" },
  }) });
});

it("keeps project reads and in-flight saves scoped to their original project", async () => {
  const stale = deferred<Snapshot>();
  ipc.mockReturnValueOnce(stale.promise);
  app.view = { kind: "project", id: "old", section: "settings" };
  component = mount(RoutingPanel, { target, props: {
    get projectId() { return app.view.kind === "project" ? app.view.id : undefined; },
  } });
  flushSync();
  app.view = { kind: "project", id: "next", section: "settings" };
  await settle();
  stale.resolve({ ...data, policy: { model: "stale-model" } });
  await settle();
  expect(target.textContent).not.toContain("stale-model");
  change("Scope", "codex");
  await settle();
  change("Model", model.id);
  const pending = deferred<Snapshot>();
  ipc.mockReturnValueOnce(pending.promise);
  button("Save routing").click();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_set", { input: {
    scope: "project", project_id: "next", provider: "codex", policy: { model: model.id },
  } });
  app.view = { kind: "project", id: "third", section: "settings" };
  await settle();
  pending.resolve({ ...data, policy: { model: model.id } });
  await settle();
  expect(select("Model").value).toBe("");
  expect(target.textContent).not.toContain("Routing saved.");
});

it("keeps token events separate from quota windows and suppresses misleading trends and benchmark times", async () => {
  vi.spyOn(Date, "now").mockReturnValue(300);
  const sample = { provider: "codex", account_id: "first", observed_at_ms: 200, remaining_pct: 0,
    weekly_remaining_pct: null, weekly_reset_at_ms: 700, reset_at_ms: 500 };
  const row = { config: "baseline", phase: "cold", injection: "none", verified: 2, failed: 0, abandoned: 0, verified_ms: 4 };
  ipc.mockResolvedValueOnce({ ...data, usage: [
    { ...sample, observed_at_ms: 100, remaining_pct: 5, weekly_remaining_pct: 20, weekly_reset_at_ms: 600 },
    { provider: "codex", account_id: "first", basis: "turn", input_tokens: 0, observed_at_ms: 300 },
    sample,
  ], benchmark: { status: "ok", rows: [row, { ...row, failed: 1, verified_ms: 123 }] } });
  component = mount(RoutingPanel, { target });
  await settle();
  const text = target.textContent.replace(/\s+/g, " ");
  expect(text).toContain("Window remaining · 0%");
  expect(text).toContain("Change · -5 pp");
  expect(text).toContain("Weekly remaining · unknown");
  expect(text).toContain("Change · unknown");
  expect(text).toContain("Input tokens · 0");
  expect(text).toContain("Output tokens · unknown");
  expect(text).toContain("4 ms");
  expect(text).not.toContain("123 ms");
});

it("does not report historical or requested model IDs as the current confirmation", async () => {
  const agent = { thread_id: "seat", provider: "codex", generation: 2, account_id: "first",
    requested_model: model.id, confirmed_model: null, reason: "waiting for runner" };
  ipc.mockResolvedValueOnce({ ...data, agents: [
    { ...agent, generation: 1, confirmed_model: "previous-generation" },
    { ...agent, account_id: "second", confirmed_model: "different-account" }, agent,
  ] });
  component = mount(RoutingPanel, { target, props: { projectId: "project",
    targets: [{ id: "seat", kind: "reviewer", generation: 2, backend: "codex", account_id: "first" }],
  } });
  await settle();
  expect(ipc).toHaveBeenCalledExactlyOnceWith("orchestration_get", { input: {
    scope: "agent", thread_id: "seat", project_id: "project", provider: "codex",
  } });
  expect(target.textContent).toContain("Confirmed · unknown");
  expect(target.textContent).toContain("waiting for runner");
  expect(target.textContent).not.toMatch(/previous-generation|different-account/);
});

it("disables unsupported policy extensions and never sends them with a normal save", async () => {
  component = mount(RoutingPanel, { target });
  await settle();
  expect(select("Reviewer model").disabled).toBe(true);
  expect(target.querySelector<HTMLInputElement>('input[type="number"]')?.disabled).toBe(true);
  change("Profile", "quality");
  change("Add to Preferred", model.id);
  const policy = { profile: "quality", preferred: [model.id] };
  ipc.mockResolvedValueOnce({ ...data, policy });
  button("Save routing").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_set", { input: { scope: "global", policy } });
  expect(target.textContent).toContain("Routing saved.");
});

it("validates advertised role, review and planner controls and keeps zero retries", async () => {
  const fields = ["role_defaults", "cross_provider_review", "max_parallel", "max_retries"];
  ipc.mockResolvedValueOnce({ ...data, supported_policy_fields: fields });
  component = mount(RoutingPanel, { target });
  await settle();
  change("Reviewer model", model.id);
  change("Reviewer effort", "high");
  change("Review by another provider", "require");
  const [parallel, retries] = target.querySelectorAll<HTMLInputElement>('input[type="number"]');
  parallel.value = "65";
  parallel.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
  expect(button("Save routing").disabled).toBe(true);
  parallel.value = "2";
  parallel.dispatchEvent(new Event("input", { bubbles: true }));
  retries.value = "0";
  retries.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
  button("Save routing").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_set", { input: { scope: "global", policy: {
    role_defaults: { reviewer: { model: model.id, effort: "high" } }, cross_provider_review: "require",
    max_parallel: 2, max_retries: 0,
  } } });
  expect(target.textContent).toContain("returned policy differs");
});

it("keeps the legacy worker input on desktop builds without orchestration commands", async () => {
  ipc.mockRejectedValueOnce("Command orchestration_get not found");
  openWorker();
  await settle();
  expect(target.querySelector("input#tm")).not.toBeNull();
  expect(target.textContent).toContain("Routing is unavailable");
  expect(button("Start worker").disabled).toBe(false);
});

it("checks previews against the selected account and keeps a failed save editable", async () => {
  component = mount(RoutingPanel, { target });
  await settle();
  change("Scope", "codex");
  await settle();
  change("Model", model.id);
  change("Preview account", "second");
  ipc.mockResolvedValueOnce({ provider: "codex", model: model.id, speed: "standard", effort: null,
    reason: "explicit request", status: "selected" });
  button("Preview route").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: {
    scope: "provider", provider: "codex", account_id: "second", policy: { model: model.id },
  } });
  expect(target.textContent).toContain("unverified for this account");
  expect(button("Save routing").disabled).toBe(true);
  change("Preview account", "first");
  ipc.mockRejectedValueOnce("storage unavailable");
  button("Save routing").click();
  await settle();
  expect(target.textContent).toContain("storage unavailable");
  expect(select("Model").value).toBe(model.id);
  expect(button("Save routing").disabled).toBe(false);
});

it("loads the dialog on demand and keeps the actual switch preview on the agent scope", async () => {
  const { default: RoutingDialog } = await import("./RoutingDialog.svelte");
  const { default: WorkerModel } = await import("./WorkerModel.svelte");
  const dialog = HTMLDialogElement.prototype;
  // jsdom has the element but no native top layer.
  Object.defineProperties(dialog, {
    showModal: { configurable: true, value(this: HTMLDialogElement) { this.open = true; } },
    close: { configurable: true, value(this: HTMLDialogElement) { this.open = false; this.dispatchEvent(new Event("close")); } },
  });
  try {
    component = mount(RoutingDialog, { target, props: { projectId: "project" } });
    flushSync();
    expect(ipc).not.toHaveBeenCalled();
    button("Model routing").click();
    await settle();
    expect(target.querySelector("dialog")?.open).toBe(true);
    expect(ipc).toHaveBeenCalledExactlyOnceWith("orchestration_get", { input: { scope: "project", project_id: "project" } });
    button("Close").click();
    await settle();
    expect(target.querySelector("dialog")).toBeNull();
  } finally {
    Reflect.deleteProperty(dialog, "showModal");
    Reflect.deleteProperty(dialog, "close");
  }
  await unmount(component);
  component = mount(WorkerModel, { target, props: { projectId: "project", accountId: "first", threadId: "worker", model: "" } });
  await settle();
  expect(select("Effort")).toBeUndefined();
  change("Model", model.id);
  ipc.mockResolvedValueOnce({ status: "blocked", reason: "conflict with a pin" });
  button("Preview route").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: {
    scope: "agent", thread_id: "worker", project_id: "project", provider: "codex", account_id: "first", policy: { model: model.id },
  } });
  expect(target.textContent).toContain("conflict with a pin");
});

const fallback = { ...model, id: "fixture-visual", capabilities: ["vision"] };
const selected = { provider: "codex", account_id: "first", status: "selected", model: fallback.id,
  speed: "standard", effort: "high", reason: "Selected visual fallback" };

it("accepts an eligible preference fallback while refusing a pin substitution", async () => {
  ipc.mockResolvedValue({ ...data, models: [model, fallback] });
  component = mount(RoutingPanel, { target, props: { projectId: "project" } });
  await settle();
  change("Scope", "codex");
  await settle();
  change("Model", model.id);
  change("Preview account", "first");
  ipc.mockResolvedValueOnce(selected);
  button("Preview route").click();
  await settle();
  expect(target.textContent).toContain(selected.reason);
  expect(target.textContent).not.toContain("Blocked");
  expect(button("Save routing").disabled).toBe(false);
  expect(select("Model").value).toBe(model.id);
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: expect.objectContaining({ preview_kind: "policy" }) });
  target.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
  flushSync();
  ipc.mockResolvedValueOnce(selected);
  button("Preview route").click();
  await settle();
  expect(button("Save routing").disabled).toBe(true);
  expect(target.textContent).toContain("Blocked");
  expect(target.textContent).not.toContain(selected.reason);
});

it("expires only the reset window after an unknown balance event", async () => {
  const now = Date.now();
  const owner = { account_id: "first", provider: "codex" };
  ipc.mockResolvedValueOnce({ ...data, usage: [
    { ...owner, observed_at_ms: now, remaining_pct: null, reset_at_ms: null },
    { ...owner, observed_at_ms: now - 5000, remaining_pct: 0, reset_at_ms: now - 1000,
      weekly_remaining_pct: 0, weekly_reset_at_ms: now + 60000 },
  ] });
  component = mount(RoutingPanel, { target });
  await settle();
  expect(target.textContent).toContain("Window remaining · unknown");
  expect(target.textContent).toContain("Weekly remaining · 0%");
});

it.each(["model", "visual"])("blocks explicit text-only visual work without preview (%s first)", async first => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  ipc.mockResolvedValueOnce({ ...data, models: [{ ...model, capabilities: ["text"] }, fallback],
    policy: { model: model.id } });
  openWorker();
  await settle();
  const visual = target.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  if (first === "model") change("Model", model.id);
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  visual.click();
  await settle();
  if (first === "visual") {
    expect(button("Start worker").disabled).toBe(false);
    change("Model", model.id);
  }
  expect(button("Start worker").disabled).toBe(true);
  button("Start worker").click();
  expect(create).not.toHaveBeenCalled();
  expect(target.textContent).toContain("visual input");
  visual.click();
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  visual.click();
  await settle();
  change("Model", fallback.id);
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  change("Model", "");
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: expect.objectContaining({ task: { visual: true } }) });
});

it("invalidates a text preview on visual work and passes the same capability to create", async () => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  ipc.mockResolvedValueOnce({ ...data, models: [model, fallback], policy: { model: model.id } });
  openWorker();
  await settle();
  ipc.mockResolvedValueOnce({ ...selected, model: model.id, reason: "text preference" });
  button("Preview route").click();
  await settle();
  expect(target.textContent).toContain("text preference");
  target.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
  await settle();
  expect(target.textContent).not.toContain("text preference");
  ipc.mockResolvedValueOnce(selected);
  button("Preview route").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: {
    scope: "project", project_id: "project", provider: "codex", account_id: "first", cloud: false, task: { visual: true },
  } });
  expect(target.textContent).toContain(selected.reason);
  button("Start worker").click();
  await settle();
  expect(create.mock.calls[0][0]).toMatchObject({ visual: true, account_id: "first", model: null });
});

it("keeps dirty profile and role edits when another account signs in and isolates scopes", async () => {
  ipc.mockResolvedValue({ ...data, supported_policy_fields: ["role_defaults"] });
  app.accountStatus.second = { id: "second", signed_in: false, detail: "", email: null, expires_at: null, error: null, fix: null };
  component = mount(RoutingPanel, { target });
  await settle();
  change("Profile", "quality");
  change("Reviewer model", model.id);
  app.accountStatus.second.signed_in = true;
  await settle();
  expect(select("Profile").value).toBe("quality");
  expect(select("Reviewer model").value).toBe(model.id);
  expect(button("Save routing").disabled).toBe(false);
  change("Scope", "codex");
  await settle();
  expect(select("Profile").value).toBe("");
  expect(select("Reviewer model").value).toBe("");
});

it("isolates unsaved agent changes when the same seat moves accounts", async () => {
  app.view = { kind: "project", id: "first", section: "settings" };
  component = mount(RoutingPanel, { target, props: {
    get targets() {
      return [{ id: "seat", backend: "codex" as const, account_id: app.view.kind === "project" ? app.view.id : null }];
    },
  } });
  await settle();
  change("Profile", "quality");
  app.view = { kind: "project", id: "second", section: "settings" };
  await settle();
  expect(select("Profile").value).toBe("");
  expect(button("Save routing").disabled).toBe(true);
});

it("holds create for destination constraints and preview, including inherited effort and model pins", async () => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  const load = deferred<Snapshot>();
  ipc.mockReturnValueOnce(load.promise);
  openWorker();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_get", { input: {
    scope: "project", project_id: "project", provider: "codex", account_id: "first", cloud: false,
  } });
  expect(button("Start worker").disabled).toBe(true);
  button("Start worker").click();
  expect(create).not.toHaveBeenCalled();
  const inherited = { ...data, models: [model, fallback],
    constraints: { pinned: true, model: model.id, effort: "high" } };
  load.resolve(inherited);
  await settle();
  expect([...select("Model").options].filter(o => !o.disabled).map(o => o.value)).toEqual(["", model.id]);
  change("Model", model.id);
  expect([...select("Effort").options].filter(o => !o.disabled).map(o => o.value)).toEqual(["", "high"]);
  await settle();
  const preview = deferred<unknown>();
  ipc.mockReturnValueOnce(preview.promise);
  button("Preview route").click();
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  preview.resolve({ ...selected, model: model.id });
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  change("Model", fallback.id);
  button("Start worker").click();
  expect(create).not.toHaveBeenCalled();
});

it("holds switch for the latest account, ignores stale reads and refuses inherited pin conflicts", async () => {
  const { default: WorkerTimeline } = await import("../views/WorkerTimeline.svelte");
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const view = { thread: { id: "switch-pin", project_id: "project", account_id: "first",
    title: "switch", status: "idle", backend: "codex" }, items: [], decisions: [], revision: "1", running: false };
  vi.spyOn(api, "threadGet").mockResolvedValue(view as unknown as import("./api.svelte").ThreadView);
  const send = vi.spyOn(api, "threadSwitch").mockResolvedValue(undefined);
  component = mount(WorkerTimeline, { target, props: { id: "switch-pin" } });
  await vi.waitFor(() => expect(button("Switch account or model")?.disabled).toBe(false));
  button("Switch account or model").click();
  await settle();
  const old = deferred<Snapshot>(), current = deferred<Snapshot>();
  ipc.mockReturnValueOnce(old.promise).mockReturnValueOnce(current.promise);
  change("Account", "first");
  change("Account", "second");
  expect(ipc).toHaveBeenLastCalledWith("orchestration_get", { input: {
    scope: "agent", project_id: "project", provider: "codex", thread_id: "switch-pin", account_id: "second",
  } });
  old.resolve(data);
  await settle();
  expect(button("Switch").disabled).toBe(true);
  button("Switch").click();
  expect(send).not.toHaveBeenCalled();
  const inherited = { ...data, models: [model, { ...model, account_id: "second" }, data.models[1]],
    constraints: { pinned: true, model: model.id } };
  current.resolve(inherited);
  await settle();
  expect([...select("Model").options].filter(o => !o.disabled).map(o => o.value)).toEqual(["", model.id]);
  expect(button("Switch").disabled).toBe(false);
  const pending = deferred<unknown>();
  ipc.mockReturnValueOnce(pending.promise);
  button("Preview route").click();
  await settle();
  expect(button("Switch").disabled).toBe(true);
  pending.resolve({ ...selected, model: model.id, account_id: "second" });
  await settle();
  expect(button("Switch").disabled).toBe(false);
  change("Model", "fixture-b");
  button("Switch").click();
  expect(send).not.toHaveBeenCalled();
});

it("uses the project cloud default for catalog, preview and create and ignores stale transport replies", async () => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  const cloud = { ...project, worker_tools: { ...project.worker_tools, cloud_default: true } };
  openWorker(cloud);
  await settle();
  expect(ipc).toHaveBeenCalledWith("orchestration_get", { input: expect.objectContaining({ account_id: "first", cloud: true }) });
  change("Model", model.id);
  await settle();
  const late = deferred<unknown>();
  ipc.mockReturnValueOnce(late.promise);
  button("Preview route").click();
  const where = () => target.querySelectorAll<HTMLInputElement>('[name="where"]');
  where()[1].click();
  await settle();
  expect(ipc).toHaveBeenCalledWith("orchestration_get", { input: expect.objectContaining({ cloud: false }) });
  expect(select("Model").value).toBe(model.id);
  late.resolve({ status: "blocked", reason: "old cloud decision" });
  await settle();
  expect(target.textContent).not.toContain("old cloud decision");
  ipc.mockResolvedValueOnce({ ...selected, model: model.id, reason: "local result" });
  button("Preview route").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: expect.objectContaining({ cloud: false }) });
  expect(target.textContent).toContain("local result");
  const oldCatalog = deferred<Snapshot>();
  ipc.mockReturnValueOnce(oldCatalog.promise);
  where()[0].click();
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  expect(target.textContent).not.toContain("local result");
  where()[1].click();
  await settle();
  oldCatalog.resolve({ ...data, models: [] });
  await settle();
  expect(select("Model").value).toBe(model.id);
  where()[0].click();
  await settle();
  ipc.mockResolvedValueOnce({ ...selected, model: model.id, effort: null, effort_source: "provider_managed", reason: "cloud result" });
  button("Preview route").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: expect.objectContaining({ account_id: "first", cloud: true, policy: { model: model.id } }) });
  expect(target.textContent).toContain("effort managed by provider");
  button("Start worker").click();
  await settle();
  expect(create.mock.calls[0][0]).toMatchObject({ cloud: true, account_id: "first", model: model.id });
  expect(create.mock.calls[0][0]).not.toHaveProperty("effort");
});

it("uses local routing for visual work and Claude despite cloud default, and blocks inherited cloud effort", async () => {
  app.accounts[1].kind = "claude";
  ipc.mockResolvedValueOnce({ ...data, inherited_effort: true });
  openWorker({ ...project, worker_tools: { ...project.worker_tools, cloud_default: true } });
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  expect(target.textContent).toContain("cannot apply inherited effort");
  ipc.mockResolvedValueOnce(data).mockResolvedValueOnce(unverified);
  const visual = target.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  visual.click();
  await settle();
  expect(ipc).toHaveBeenCalledWith("orchestration_get", { input: expect.objectContaining({ cloud: false }) });
  expect(button("Start worker").disabled).toBe(false);
  ipc.mockResolvedValueOnce({ ...data, constraints: { pinned: true, effort: "medium", model: model.id } });
  visual.click();
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  expect(target.textContent).toContain("pinned effort");
  account(1);
  await settle();
  expect(ipc).toHaveBeenCalledWith("orchestration_get", { input: expect.objectContaining({ cloud: false, provider: "claude", account_id: "second" }) });
});

it("previews the project default and retains draft settings when switching preview transport", async () => {
  ipc.mockResolvedValue({ ...data, cloud: true });
  component = mount(RoutingPanel, { target, props: { projectId: "project" } });
  await settle();
  change("Scope", "codex");
  await settle();
  change("Profile", "quality");
  change("Preview account", "first");
  expect(select("Preview transport").value).toBe("cloud");
  ipc.mockResolvedValueOnce({ ...selected, model: model.id, effort: null, effort_source: "provider_managed" });
  button("Preview route").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: expect.objectContaining({ cloud: true, account_id: "first" }) });
  expect(target.textContent).toContain("effort managed by provider");
  ipc.mockResolvedValueOnce(data);
  change("Preview transport", "local");
  await settle();
  expect(select("Profile").value).toBe("quality");
  expect(target.textContent).not.toContain("effort managed by provider");
  ipc.mockResolvedValueOnce({ ...selected, model: model.id });
  button("Preview route").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: expect.objectContaining({ cloud: false, account_id: "first" }) });
});

const unverified = { status: "unverified", account_id: "first", provider: "codex", model: null,
  effort: null, speed: "standard", reason: "CLI default, model unverified" };

it("keeps the unverified CLI default usable before and after Preview but respects real refusals", async () => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  ipc.mockResolvedValueOnce(data).mockResolvedValue(unverified);
  openWorker();
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  expect(target.textContent).toContain(unverified.reason);
  button("Preview route").click();
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  expect(target.textContent).toContain(unverified.reason);
  button("Start worker").click();
  await settle();
  expect(create.mock.calls[0][0].model).toBeNull();
  ipc.mockResolvedValueOnce({ status: "blocked", reason: "outside subscription" });
  button("Preview route").click();
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  expect(target.textContent).toContain("outside subscription");
});

it.each(["model", "visual"])("checks backend visual quality without clicking Preview (%s first)", async first => {
  const create = vi.spyOn(api, "threadCreate").mockRejectedValue("mock stopped");
  const weak = { ...model, capabilities: ["vision"] };
  const delayed = deferred<unknown>();
  ipc.mockImplementation(async (cmd, args) => {
    if (cmd === "orchestration_get") return { ...data, models: [weak, fallback], policy: { model: weak.id } };
    const input = (args as { input: { task?: { visual?: boolean }; policy?: { model?: string } } }).input;
    if (!input.task?.visual) return { ...selected, model: weak.id };
    return input.policy?.model === weak.id ? delayed.promise : selected;
  });
  openWorker();
  await settle();
  const visual = target.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
  if (first === "model") change("Model", weak.id);
  else visual.click();
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  if (first === "model") visual.click();
  else change("Model", weak.id);
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  button("Start worker").click();
  delayed.resolve({ status: "blocked", reason: "below quality floor" });
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  expect(target.textContent).toContain("below quality floor");
  expect(create).not.toHaveBeenCalled();
  change("Model", "");
  await settle();
  expect(button("Start worker").disabled).toBe(false);
  expect(target.textContent).toContain(selected.reason);
  button("Start worker").click();
  await settle();
  expect(create.mock.calls[0][0]).toMatchObject({ visual: true, model: null });
});

it("ignores a late success after the visual requirement changes", async () => {
  const old = deferred<unknown>();
  ipc.mockResolvedValueOnce({ ...data, models: [fallback] }).mockResolvedValue(unverified);
  openWorker();
  await settle();
  ipc.mockReturnValueOnce(old.promise);
  change("Model", fallback.id);
  ipc.mockResolvedValueOnce({ status: "blocked", reason: "below quality floor" });
  target.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
  await settle();
  old.resolve(selected);
  await settle();
  expect(target.textContent).toContain("below quality floor");
  expect(button("Start worker").disabled).toBe(true);
});

// T497: a saved generic opus validates, previews and saves like the exact ID the backend routes.
it("accepts a saved generic opus in the routing editor and still blocks a real mismatch", async () => {
  const opus: Model = { ...model, id: "claude-opus-5-6", provider: "claude", account_id: "anthropic" };
  const older: Model = { ...opus, id: "claude-opus-5-5" };
  app.accounts = [{ id: "anthropic", name: "anthropic", kind: "claude", folder: null }];
  const saved = { model: "opus", pinned: true };
  ipc.mockResolvedValue({ ...data, policy: saved, models: [opus, older] });
  component = mount(RoutingPanel, { target });
  await settle();
  change("Scope", "claude");
  await settle();
  expect(target.textContent).not.toContain("is unavailable");
  expect(select("Model").selectedOptions[0].textContent).toBe("opus (claude-opus-5-6)");
  expect(button("Preview route").disabled).toBe(false);
  const route = { provider: "claude", account_id: "anthropic", status: "selected", speed: "standard", effort: "medium", reason: "Pinned model" };
  change("Preview account", "anthropic");
  ipc.mockResolvedValueOnce({ ...route, model: opus.id });
  button("Preview route").click();
  await settle();
  expect(target.textContent).toContain("Pinned model");
  expect(target.textContent).not.toContain("Blocked");
  // An edit saves the policy as typed, and the editor accepts the same policy back.
  change("Effort", "high");
  expect(button("Save routing").disabled).toBe(false);
  ipc.mockResolvedValueOnce({ ...data, policy: { ...saved, effort: "high" }, models: [opus, older] });
  button("Save routing").click();
  await settle();
  expect(ipc).toHaveBeenLastCalledWith("orchestration_set", { input: { scope: "provider", provider: "claude", policy: { ...saved, effort: "high" } } });
  expect(target.textContent).toContain("Routing saved.");
  // A preview that names another Opus is still a mismatch for the pin.
  ipc.mockResolvedValueOnce({ ...route, model: older.id });
  button("Preview route").click();
  await settle();
  expect(target.textContent).toContain("The preview did not select the requested model.");
  // Without the exact ID confirmed, the generic name stays unavailable.
  await unmount(component);
  ipc.mockResolvedValue({ ...data, policy: saved, models: [older] });
  component = mount(RoutingPanel, { target });
  await settle();
  change("Scope", "claude");
  await settle();
  expect(target.textContent).toContain("claude-opus-5-6 is unavailable");
  expect(button("Preview route").disabled).toBe(true);
});

// T502: every picker and list applies the same eligibility as the backend.
const claude: Model = { ...model, provider: "claude", account_id: "first", id: "claude-opus-5-6" };
const wide: Model = { ...claude, id: "claude-opus-5-6[1m]" };
const olderOpus: Model = { ...claude, id: "claude-opus-5-5" };
const olderWide: Model = { ...claude, id: "claude-opus-5-5[1m]" };
const sonnet: Model = { ...claude, id: "claude-sonnet-5-5" };
const family = [claude, wide, olderOpus, olderWide, sonnet];
const enabled = (field: HTMLSelectElement) => [...field.options].filter(o => !o.disabled).map(o => o.value);
async function openEditor(policy: Snapshot["policy"], models = family) {
  app.accounts = [{ id: "first", name: "first", kind: "claude", folder: null }];
  ipc.mockResolvedValue({ ...data, policy, models,
    supported_policy_fields: ["role_defaults", "denied", "preferred", "fallbacks", "model", "pinned"] });
  component = mount(RoutingPanel, { target });
  await settle();
  change("Scope", "claude");
  await settle();
}

it("keeps 5.6 and its [1m] variant disabled in the editor while generic opus is denied", async () => {
  for (const denied of [["opus"], ["claude-opus-5-6"]]) {
    await openEditor({ denied });
    const rest = [olderOpus.id, olderWide.id, sonnet.id];
    expect(enabled(select("Model"))).toEqual(["", ...rest]);
    expect(select("Model").querySelector<HTMLOptionElement>(`option[value="${claude.id}"]`)!.textContent).toBe(claude.id + " (denied)");
    expect(select("Model").querySelector<HTMLOptionElement>(`option[value="${wide.id}"]`)!.textContent).toBe(wide.id + " (denied)");
    expect(enabled(select("Add to Preferred"))).toEqual(rest);
    expect(enabled(select("Add to Fallbacks"))).toEqual(rest);
    expect(enabled(select("Worker model"))).toEqual(["", ...rest]);
    // An exact older pin stays selectable and valid next to the denial.
    change("Model", olderOpus.id);
    expect(target.querySelector('[role="alert"]')).toBeNull();
    expect(button("Preview route").disabled).toBe(false);
    await unmount(component);
  }
  // Denying only the variant leaves the base selectable.
  await openEditor({ denied: ["opus[1m]"] });
  expect(enabled(select("Model"))).toEqual(["", claude.id, olderOpus.id, olderWide.id, sonnet.id]);
  await unmount(component);
  // A paid base disables its variant, and an older variant answers only to its own base.
  await openEditor({}, [{ ...claude, paid: true }, wide, olderOpus, olderWide, sonnet]);
  expect(enabled(select("Model"))).toEqual(["", olderOpus.id, olderWide.id, sonnet.id]);
  // A saved request for the denied model is refused, not silently accepted.
  await unmount(component);
  await openEditor({ denied: ["opus"], model: wide.id, pinned: true });
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("is denied");
  expect(button("Preview route").disabled).toBe(true);
});

it("keeps a [1m] variant disabled in the worker picker while its base is denied or restricted", async () => {
  const claudeProject = { ...project, default_worker_accounts: ["first"] } as Project;
  const cases: [Snapshot, string[]][] = [
    // The backend reports a generic denial with the exact ID beside it.
    [{ ...data, models: family, constraints: { denied: ["opus", claude.id] } }, [olderOpus.id, olderWide.id, sonnet.id]],
    [{ ...data, models: family, constraints: { denied: [claude.id] } }, [olderOpus.id, olderWide.id, sonnet.id]],
    [{ ...data, models: family, constraints: { denied: ["opus"] } }, [olderOpus.id, olderWide.id, sonnet.id]],
    [{ ...data, models: [{ ...claude, requires_extra_usage: true }, wide, olderOpus, olderWide, sonnet] }, [olderOpus.id, olderWide.id, sonnet.id]],
    [{ ...data, models: [{ ...claude, account_available: false }, wide, sonnet] }, [sonnet.id]],
    // Older pins answer to their own base only, and nothing restricted means everything is offered.
    [{ ...data, models: family, constraints: { denied: [olderOpus.id] } }, [claude.id, wide.id, sonnet.id]],
    [{ ...data, models: family }, family.map(m => m.id)],
  ];
  for (const [snapshot, offered] of cases) {
    app.accounts = [{ id: "first", name: "first", kind: "claude", folder: null }];
    ipc.mockImplementation(async cmd => cmd === "orchestration_preview"
      ? { status: "blocked", provider: "claude", model: null, effort: null, speed: "standard", reason: "test" } : snapshot);
    openWorker(claudeProject);
    await settle();
    expect(enabled(select("Model"))).toEqual(["", ...offered]);
    if (!offered.includes(wide.id)) {
      expect(select("Model").querySelector<HTMLOptionElement>(`option[value="${wide.id}"]`)!.textContent).toBe(wide.id + " (unavailable)");
    }
    await unmount(component);
  }
  component = mount(RoutingPanel, { target });
});

it("labels a confirmed generic opus in the routing order as the model it routes to", async () => {
  const rows = () => [...target.querySelectorAll(".list .row .grow")].map(e => e.textContent);
  await openEditor({ profile: "balanced", preferred: ["opus", sonnet.id], fallbacks: ["opus[1m]"] });
  expect(rows()).toEqual(["opus (claude-opus-5-6)", sonnet.id, "opus[1m] (claude-opus-5-6[1m])"]);
  expect(target.querySelector('[role="alert"]')).toBeNull();
  // The exact IDs it stands for cannot be added a second time.
  expect(enabled(select("Add to Preferred"))).toEqual([wide.id, olderOpus.id, olderWide.id]);
  await unmount(component);
  // Not confirmed, or the base restricted: unavailable, as before.
  await openEditor({ preferred: ["opus"], fallbacks: ["opus[1m]"] }, [{ ...claude, paid: true }, wide, olderOpus, sonnet]);
  expect(rows()).toEqual(["opus (unavailable)", "opus[1m] (unavailable)"]);
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("unavailable");
  await unmount(component);
  await openEditor({ preferred: ["opus"] }, [olderOpus, sonnet]);
  expect(rows()).toEqual(["opus (unavailable)"]);
  await unmount(component);
  // An exact older entry is labelled as typed.
  await openEditor({ preferred: [olderOpus.id] });
  expect(rows()).toEqual([olderOpus.id]);
});
