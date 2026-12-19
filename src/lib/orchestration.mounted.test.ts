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
function openWorker() {
  component = mount(NewThread, { target, props: { project } });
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
  ipc.mockReset().mockResolvedValue(data);
  app.accounts = ["first", "second"].map(id => ({ id, name: id, kind: "codex", folder: null }));
});
afterEach(async () => {
  await unmount(component);
  target.remove();
  app.view = { kind: "ask" };
  vi.restoreAllMocks();
  app.accounts = [];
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
  openWorker();
  await settle();
  expect([...select("Model").options].filter(o => !o.disabled).map(o => o.value)).toEqual(["", model.id]);
  change("Model", model.id);
  change("Effort", "high");
  target.querySelectorAll<HTMLInputElement>('[name="where"]')[0].click();
  await settle();
  expect(button("Start worker").disabled).toBe(true);
  expect(target.textContent).toContain("cannot override effort");
  target.querySelectorAll<HTMLInputElement>('[name="where"]')[1].click();
  await settle();
  ipc.mockResolvedValueOnce({ status: "selected", model: "fixture-b", effort: "high",
    speed: "standard", provider: "codex", reason: "substituted" });
  button("Preview route").click();
  await settle();
  expect(target.textContent).toContain("did not select the requested model");
  expect(button("Start worker").disabled).toBe(true);
  expect(ipc).toHaveBeenLastCalledWith("orchestration_preview", { input: {
    scope: "project", project_id: "project", provider: "codex", policy: { model: model.id, effort: "high" },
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
  button("Start worker").click();
  await settle();
  expect(create.mock.calls[1][0]).toMatchObject({ account_id: "first", model: model.id, effort: "medium", cloud: false });
  expect(ipc.mock.calls.map(([cmd]) => cmd)).toEqual(["orchestration_get"]);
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
