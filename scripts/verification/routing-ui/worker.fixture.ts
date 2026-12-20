// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import NewThread from "../../../src/views/NewThread.svelte";
import WorkerTimeline from "../../../src/views/WorkerTimeline.svelte";
import { app } from "../../../src/lib/state.svelte";
import { forgetHistory } from "../../../src/lib/historyCache";
import type { Project, Settings, ThreadView } from "../../../src/lib/api.svelte";
import type { Decision, Model, Policy, Provider, Snapshot } from "../../../src/lib/orchestration";

// Exercise the real desktop command wrappers, including their argument envelopes.
vi.hoisted(() => { Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {} }); });
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));

const ipc = vi.mocked(invoke);
const target = document.createElement("main");
const shared = "fixture-shared";
const project = {
  id: "project", default_worker_accounts: ["first"], github_repo: "fixture/repo",
  worker_tools: { cloud_default: false, claude_cloud_default: true },
} as Project;
const worker: ThreadView = {
  thread: {
    id: "local-worker", project_id: project.id, kind: "worker", generation: 3,
    backend: "codex", account_id: "first", cloud: false, cloud_env: null,
    status: "idle", title: "Fixture", number: 1, task: "Check", profile: "edit_in_worktree",
    model: null, visual: false, session_id: null, branch: null, base: null, worktree_path: null,
    started_at: null, updated_at: null, issue: null, pr_url: null, plan: null, error: null,
    last_activity: null, created_by: "user", extra_allow: [],
  },
  decisions: [], items: [], revision: "1", unchanged: false, has_older: false,
  running: false, dirty: null, git_error: null, delivery: null,
};

type Input = { account_id: string; provider: Provider; cloud?: boolean; policy?: Policy };
let read: (input: Input) => Snapshot | Promise<Snapshot>;
let preview: (input: Input) => Decision | Promise<Decision>;
let timeline: ThreadView;
let component: ReturnType<typeof mount>;

function row(account_id: string, expires_at_ms?: number): Model {
  return { id: shared, provider: "codex", account_id, transport: "local", available: true,
    billing: "subscription", billing_source: "owner", expires_at_ms, source: "codex:model/list",
    verified: true, current: true, auto: true, efforts: ["medium", "high"], speeds: ["standard"] };
}

function catalog(models: Model[], constraints: Policy = {}): Snapshot {
  return { policy: {}, agents: [], usage: [], models, constraints };
}

function selected(account_id: string): Decision {
  return { status: "selected", provider: "codex", account_id, model: shared,
    effort: "medium", speed: "standard", reason: "Accepted for " + account_id };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
  vi.setSystemTime(Date.UTC(2030, 0, 1));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  document.body.append(target);
  timeline = structuredClone(worker);
  app.settings = { github_enabled: true, devices: [], default_device: "fixture-device" } as Settings;
  app.accounts = ["first", "second", "web"].map(id => ({
    id, name: id, kind: id === "web" ? "claude" : "codex", folder: null,
  }));
  read = () => catalog([row("first"), row("second")]);
  preview = input => selected(input.account_id);
  ipc.mockReset().mockImplementation(async (cmd, args) => {
    const input = (args as { input: Input })?.input;
    switch (cmd) {
      case "thread_get": return timeline;
      case "thread_running": return false;
      case "orchestration_get": return read(input);
      case "orchestration_preview": return preview(input);
      case "thread_create":
      case "thread_switch": throw new Error("Fixture stopped at the IPC boundary");
      default: throw new Error("Unexpected command " + cmd);
    }
  });
});

afterEach(async () => {
  await unmount(component);
  target.remove();
  forgetHistory(null);
  app.settings = null;
  app.accounts = [];
  vi.unstubAllGlobals();
  vi.useRealTimers();
  const allowed = ["thread_get", "thread_running", "orchestration_get", "orchestration_preview",
    "thread_create", "thread_switch"];
  expect(ipc.mock.calls.filter(([cmd]) => !allowed.includes(cmd))).toEqual([]);
});

async function settle(ms = 0) {
  flushSync();
  await vi.advanceTimersByTimeAsync(ms);
  flushSync();
}

const button = (name: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === name)!;
const picker = () => target.querySelector<HTMLSelectElement>("#tm")!;
const writes = () => ipc.mock.calls.filter(([cmd]) => cmd === "thread_create" || cmd === "thread_switch");

async function click(control: HTMLElement) {
  control.click();
  await settle();
}

async function choose(field: HTMLSelectElement, value: string) {
  field.value = value;
  expect(field.value).toBe(value);
  field.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}

async function openCreate() {
  component = mount(NewThread, { target, props: { project } });
  flushSync();
  for (const id of ["tt", "tk"]) {
    const input = target.querySelector<HTMLInputElement | HTMLTextAreaElement>("#" + id)!;
    input.value = "Fixture";
    input.dispatchEvent(new Event("input", { bubbles: true }));
  }
  await settle();
}

async function openSwitch() {
  component = mount(WorkerTimeline, { target, props: { id: worker.thread.id } });
  await settle();
  await click(button("Switch account or model"));
  return target.querySelector<HTMLSelectElement>('select[aria-label="Account"]')!;
}

async function cannotSend(name: string) {
  expect(button(name).disabled).toBe(true);
  await click(button(name));
  expect(writes()).toEqual([]);
}

it("keeps Claude web and its permission gate when a previous local Codex preview arrives", async () => {
  const old = deferred<Decision>();
  read = input => input.account_id === "web" ? { ...catalog([]), cloud: true } : catalog([row("first")]);
  preview = input => {
    if (input.account_id === "web") return { account_id: "web", provider: "claude", status: "unverified",
      model: null, effort: null, speed: "standard", reason: "CLI default, model unverified" };
    return input.policy?.model ? old.promise : selected("first");
  };
  await openCreate();
  await choose(picker(), shared);
  expect(ipc).toHaveBeenCalledWith("orchestration_preview", { input: {
    scope: "project", project_id: project.id, account_id: "first", provider: "codex",
    cloud: false, policy: { model: shared },
  } });
  await cannotSend("Start worker");
  await click(target.querySelector<HTMLInputElement>('input[name="acct"][value="web"]')!);
  const destination = { scope: "project", project_id: project.id, account_id: "web", provider: "claude", cloud: true };
  expect(ipc).toHaveBeenCalledWith("orchestration_get", { input: destination });
  expect(ipc).toHaveBeenCalledWith("orchestration_preview", { input: destination });
  await click(target.querySelector<HTMLInputElement>('input[name="prof"][value="read_only"]')!);
  old.resolve(selected("first"));
  await settle();
  expect(target.textContent).toContain("Read-only cloud execution is unsupported");
  expect(target.textContent).not.toContain("Accepted for first");
  await cannotSend("Start worker");
  await click(target.querySelector<HTMLInputElement>('input[name="prof"][value="edit_in_worktree"]')!);
  expect(button("Start worker").disabled).toBe(false);
  await click(button("Start worker"));
  expect(writes()).toStrictEqual([["thread_create", { req: {
    account_id: "web", project_id: project.id, profile: "edit_in_worktree", title: "Fixture",
    task: "Fixture", issue: null, visual: false, cloud: true, device: null, model: null,
  } }]]);
});

it("keeps a destination account pin rejection after a late successful switch preview", async () => {
  const old = deferred<Decision>();
  let rejected = true;
  read = input => {
    if (input.account_id === "second" && rejected) throw new Error("Account conflicts with pin");
    return catalog([row("first"), row("second")], { pinned: true, model: shared });
  };
  preview = input => input.account_id === "first" ? old.promise : selected("second");
  const account = await openSwitch();
  await choose(account, "first");
  await choose(picker(), shared);
  await click(button("Preview route"));
  await cannotSend("Switch");
  await choose(account, "second");
  expect(ipc).toHaveBeenCalledWith("orchestration_get", { input: {
    scope: "agent", project_id: project.id, thread_id: worker.thread.id, provider: "codex", account_id: "second",
  } });
  old.resolve(selected("first"));
  await settle();
  expect(target.textContent).toContain("Account conflicts with pin");
  expect(target.textContent).not.toContain("Accepted for first");
  await cannotSend("Switch");

  rejected = false;
  await click(button("Reload models"));
  expect(picker().value).toBe("");
  await choose(picker(), shared);
  await click(button("Preview route"));
  expect(ipc).toHaveBeenCalledWith("orchestration_preview", { input: {
    scope: "agent", project_id: project.id, thread_id: worker.thread.id,
    account_id: "second", provider: "codex", policy: { model: shared },
  } });
  expect(target.textContent).toContain("Accepted for second");
  await click(button("Switch"));
  expect(writes()).toStrictEqual([["thread_switch", { id: worker.thread.id, accountId: "second", model: shared }]]);
});

it.each(["create", "switch"])("blocks %s when coverage for the pinned destination expires during preview", async mode => {
  const destination = mode === "create" ? "first" : "second";
  const other = destination === "first" ? "second" : "first";
  const action = mode === "create" ? "Start worker" : "Switch";
  const expires = Date.now() + 1000;
  const pending = deferred<Decision>();
  const refresh = deferred<Snapshot>();
  const pin = { pinned: true, model: shared };
  read = () => Date.now() < expires ? catalog([row(destination, expires), row(other)], pin) : refresh.promise;
  preview = input => input.policy?.model ? pending.promise : selected(destination);
  if (mode === "create") await openCreate();
  else await choose(await openSwitch(), destination);
  await choose(picker(), shared);
  if (mode === "switch") await click(button("Preview route"));
  expect(ipc).toHaveBeenCalledWith("orchestration_preview", { input: expect.objectContaining({
    scope: mode === "create" ? "project" : "agent", account_id: destination, policy: { model: shared },
  }) });
  expect(target.textContent).toContain("Checking route");
  await cannotSend(action);
  const reads = () => ipc.mock.calls.filter(([cmd]) => cmd === "orchestration_get").length;
  const before = reads();
  await settle(1000);
  expect(reads()).toBe(before + 1);
  expect(picker().disabled).toBe(true);
  pending.resolve(selected(destination));
  await settle();
  await cannotSend(action);

  // The same ID remains eligible on a different account only.
  const expired = { ...row(destination), available: false, billing: "unknown", billing_source: "unknown", auto: false };
  refresh.resolve(catalog([expired, row(other)], pin));
  await settle();
  expect(picker().querySelector<HTMLOptionElement>('option[value="' + shared + '"]')!.disabled).toBe(true);
  expect(target.textContent).toContain("No model satisfies the destination constraints");
  expect(target.textContent).not.toContain("Accepted for " + destination);
  await cannotSend(action);
});

it("does not offer local switching for a pending writable Codex cloud worker", async () => {
  Object.assign(timeline.thread, { cloud: true, status: "cloud_pending" });
  component = mount(WorkerTimeline, { target, props: { id: timeline.thread.id } });
  await settle();
  expect(target.textContent).toContain("Codex cloud");
  expect(button("Instructions").disabled).toBe(false);
  expect(button("Switch account or model")).toBeUndefined();
  expect(ipc.mock.calls.some(([cmd]) => cmd.startsWith("orchestration_"))).toBe(false);
  expect(writes()).toEqual([]);
});
