// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import RoutingPanel from "./RoutingPanel.svelte";
import type { Project } from "./api.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";

vi.hoisted(() => { Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }); });
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));

const CMD = "orchestration_migration_preview";
const ipc = vi.mocked(invoke);
const target = document.createElement("main");
let panel: ReturnType<typeof mount>;
let replies: { resolve: (value: unknown) => void; reject: (error: unknown) => void }[];
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
const button = () => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === "Preview migration")!;
const result = () => target.querySelector('[aria-label="Migration preview result"]');
const calls = () => ipc.mock.calls.filter(([cmd]) => cmd === CMD);
const list = (...ids: string[]) => ids.map(id => ({ id, name: "Project " + id }) as Project);
function choose(id: string) {
  const select = target.querySelector<HTMLSelectElement>('[aria-label="Migration project"]')!;
  select.value = id;
  select.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
}
const report = (id: string, model: string) => ({
  project_id: id, status: "preview", legacy: { max_workers: 7 },
  delegation: { default: { status: "selected", account_id: "first", provider: "claude", reason: "Plain worker" },
    claude: { status: "selected", account_id: "first", provider: "claude", reason: "Plain worker" },
    codex: { status: "blocked", account_id: null, provider: null, reason: "No Codex account" } },
  overrides: [{ scope: "project", id, provider: "", policy: { max_parallel: 2 } }],
  routes: [{ role: "coordinator", status: "explicit", reason: "Keep the session", assignment: "saved", account_id: "first",
    thread_id: "seat", stored_account_id: "first", stored_model: model, transport: "local", model, effort: null,
    model_source: "thread.model", coverage: "unknown", allowance: "unknown" }],
});

beforeEach(async () => {
  replies = [];
  ipc.mockReset().mockImplementation(cmd => cmd === CMD
    ? new Promise((resolve, reject) => { replies.push({ resolve, reject }); })
    : Promise.resolve({ models: [], usage: [], agents: [], policy: {} }));
  app.accounts = [{ id: "first", name: "Main account", kind: "claude", folder: null }];
  projects.list = list("a", "b");
  document.body.append(target);
  panel = mount(RoutingPanel, { target, props: { settings: true } });
  await settle();
});
afterEach(async () => {
  await unmount(panel);
  target.remove();
  app.accounts = [];
  projects.list = [];
});

it("reads one project only on request and never saves", async () => {
  expect(button().disabled).toBe(true);
  choose("a");
  await settle();
  expect(calls()).toEqual([]);
  button().click();
  flushSync();
  expect(button().disabled).toBe(true);
  expect(calls()).toEqual([[CMD, { projectId: "a" }]]);
  replies[0].resolve(report("a", "model-a"));
  await settle();
  for (const text of ["Main account", "model-a", "thread.model", "No Codex account", "max_parallel"]) {
    expect(result()!.textContent).toContain(text);
  }
  expect(new Set(ipc.mock.calls.map(([cmd]) => cmd))).toEqual(new Set(["orchestration_get", CMD]));
});

it("clears output on a project switch and ignores the late reply", async () => {
  choose("a");
  button().click();
  replies[0].resolve(report("a", "model-a"));
  await settle();
  expect(result()).not.toBeNull();
  choose("b");
  expect(result()).toBeNull();

  button().click();
  choose("a");
  expect(button().disabled).toBe(false);
  button().click();
  replies[1].resolve(report("b", "model-b"));
  await settle();
  expect(result()).toBeNull();
  expect(button().disabled).toBe(true);
  replies[2].resolve(report("a", "model-new"));
  await settle();
  expect(result()!.textContent).toContain("model-new");

  projects.list = list("b");
  flushSync();
  expect(result()).toBeNull();
  expect(button().disabled).toBe(true);
});

it("shows failures and rejects another project's report", async () => {
  choose("a");
  button().click();
  replies[0].resolve(report("b", "model-b"));
  await settle();
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("Invalid migration preview");
  button().click();
  flushSync();
  expect(target.querySelector('[role="alert"]')).toBeNull();
  replies[1].resolve({ project_id: "a", status: "unknown", reason: "Project not found", routes: [], overrides: [] });
  await settle();
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("Project not found");
  button().click();
  replies[2].reject("only available in the main window");
  await settle();
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("main window");
  expect(result()).toBeNull();
});
