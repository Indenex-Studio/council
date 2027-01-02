// @vitest-environment jsdom
import { beforeEach, afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { chat } from "./chat.svelte";
import ThreadView from "../views/ThreadView.svelte";
import { api, type CloudMonitor, type CloudStatus, type Item, type ThreadEvent, type ThreadView as Snapshot } from "./api.svelte";
import { forgetHistory, historyCache, PAGE } from "./historyCache";

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});

const events = vi.hoisted(() => new Map<string, (event: ThreadEvent) => void>());
vi.mock("./api.svelte", async original => ({
  ...await original<typeof import("./api.svelte")>(),
  onEvent: async (name: string, cb: (event: ThreadEvent) => void) => {
    events.set(name, cb);
    return () => events.delete(name);
  },
}));

const target = document.createElement("main");
HTMLElement.prototype.scrollTo = vi.fn();
const identity = { thread_id: "worker", generation: 7, project_id: "project", account_id: "account" };
const emit = (event: ThreadEvent) => events.get("thread-event")!(event);
const settle = () => vi.advanceTimersByTimeAsync(0);
const resume = () => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === "Resume");
let component: ReturnType<typeof mount>;

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

function open(running: boolean, items: Item[] = []) {
  vi.useFakeTimers();
  const page = deferred<Snapshot>();
  const registry = deferred<boolean>();
  const snapshot: Snapshot = {
    thread: {
      id: identity.thread_id, project_id: identity.project_id, account_id: identity.account_id,
      generation: identity.generation, number: 1, kind: "worker", backend: "claude", title: "Worker",
      status: "working", profile: "read_only", task: "Test", model: null, session_id: null,
      worktree_path: null, branch: null, base: null, issue: null, pr_url: null, started_at: null,
      updated_at: null, last_activity: null, created_by: "user", error: null, plan: null,
      extra_allow: [], visual: false, cloud: false, cloud_env: null,
    },
    items, running, dirty: null, delivery: null, git_error: null, decisions: [],
    revision: "initial", has_older: false, unchanged: false,
  };
  const get = vi.spyOn(api, "threadGet").mockReturnValueOnce(page.promise)
    .mockResolvedValue({ ...snapshot, items: [] });
  const probe = vi.spyOn(api, "threadRunning").mockReturnValue(registry.promise);
  component = mount(ThreadView, { target, props: { id: identity.thread_id } });
  flushSync();
  expect(get).toHaveBeenCalledExactlyOnceWith(identity.thread_id, PAGE);
  return { get, probe, registry, snapshot, deliver: () => page.resolve(snapshot) };
}

afterEach(async () => {
  await unmount(component);
  forgetHistory(null);
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it.each(["completed", "failed", "unknown"] as const)("shows saved read-only Codex history without a worker (%s)", async outcome => {
  const item: Item = { id: "old", thread_id: identity.thread_id, kind: "user", text: "first",
    created_at: 1, label: "User", data: { session: "old-task", account: identity.account_id, env: null },
    status: "cloud_uncertain", ref: null };
  const { snapshot, deliver } = open(false, [item, { ...item, id: "held", status: "cloud_pending" }]);
  const previous = chat.now;
  chat.now = 10_000_000;
  Object.assign(snapshot.thread, { cloud: true, backend: "codex", session_id: "old-task", status: "stopped",
    profile: "read_only", cloud_monitor: outcome === "unknown" ? null : {
      state: outcome, passive: true, disconnected: true, last_activity: chat.now - 65 * 60_000,
      last_event: chat.now - 64 * 60_000, last_check: chat.now, last_busy: null,
    } });
  const recover = vi.spyOn(api, "threadCloudRecover").mockResolvedValue(undefined);
  const resumeWorker = vi.spyOn(api, "threadResume");
  const send = vi.spyOn(api, "threadSend");
  deliver();
  await settle();
  expect(target.textContent).toContain("old-task");
  expect(target.textContent).toContain("Current status unknown");
  expect(target.textContent).toContain(outcome === "unknown" ? "Last turn outcome unknown" : "Last recorded turn " + outcome);
  expect(target.textContent).toContain(outcome === "unknown" ? "Last Codex progress unknown" : "Last Codex progress 65 min ago");
  expect(target.textContent).not.toMatch(/Restore monitor|Draft summary|Retry rejected|Send pending|Open reviewed draft/);
  expect(target.querySelector("textarea")).toBeNull();
  const ack = [...target.querySelectorAll("button")].find(b => b.textContent.includes("Acknowledge without resending"));
  if (outcome === "unknown") {
    expect(ack).toBeUndefined();
  } else {
    ack!.click();
    await settle();
    expect(recover).toHaveBeenCalledExactlyOnceWith("worker", 7, "old", "cloud_uncertain");
  }
  expect(resumeWorker).not.toHaveBeenCalled();
  expect(send).not.toHaveBeenCalled();
  chat.now = previous;
});

it("offers recovery only for the oldest unsent cloud item and never retries uncertainty", async () => {
  const item: Item = { id: "old", thread_id: identity.thread_id, kind: "user", text: "first",
    created_at: 1, label: "User", data: null, status: "cloud_rejected", ref: null };
  const { snapshot, deliver } = open(true, [item, { ...item, id: "later", text: "second", status: "cloud_pending" }]);
  snapshot.thread.cloud = true;
  snapshot.thread.backend = "codex";
  snapshot.thread.profile = "edit_in_worktree";
  const recover = vi.spyOn(api, "threadCloudRecover").mockResolvedValue(undefined);
  deliver();
  await settle();
  expect(target.textContent).toContain("Pending · not sent");
  expect(target.textContent).toContain("Retry rejected message");
  expect(target.textContent).not.toContain("Send pending message");
  emit({ ...identity, kind: "item_updated", item: { ...item, status: "cloud_uncertain" } });
  await settle();
  expect(target.textContent).not.toContain("Retry rejected message");
  expect(recover).not.toHaveBeenCalled();
  [...target.querySelectorAll("button")].find(b => b.textContent.includes("Acknowledge without resending"))!.click();
  await settle();
  expect(recover).toHaveBeenCalledExactlyOnceWith("worker", 7, "old", "cloud_uncertain");
});

it("ages provider progress across restart independently of local checks and busy replies", async () => {
  const { snapshot, deliver } = open(true);
  const at = (hm: string) => Date.parse(`2026-01-01T${hm}:00Z`);
  const previous = chat.now;
  const monitor = { state: "stale" as const, since: at("22:05"), last_event: at("21:00"),
    last_activity: at("21:00"), activity: "Command", last_check: at("22:05"),
    last_busy: at("22:05"), transport_error: at("21:01"), disconnected: true, warned: true };
  snapshot.thread.cloud = true;
  snapshot.thread.backend = "codex";
  snapshot.thread.profile = "edit_in_worktree";
  snapshot.thread.last_activity = "busy for 0 min";
  chat.now = at("22:05");
  deliver();
  await settle();
  expect(target.textContent).toContain("Last Codex progress unknown");
  expect(target.textContent).not.toContain("busy for 0 min");
  emit({ ...identity, kind: "cloud_monitor", session_id: "fixture", monitor });
  await settle();
  expect(target.textContent).toContain("Last Codex progress 65 min ago");
  chat.now = at("22:53");
  emit({ ...identity, kind: "cloud_monitor", session_id: "fixture", monitor: {
    ...monitor, last_check: chat.now, last_busy: chat.now,
  } });
  await settle();
  expect(target.textContent).toContain("Last Codex progress 113 min ago");
  expect(target.textContent).toContain("Local CLI help checked");
  expect(target.textContent).toContain("Busy confirmed");
  chat.now = previous;
});

it("requires a matching stream and honors provider verdicts during and after opening", async () => {
  const { snapshot, deliver } = open(true);
  const confirmed: CloudStatus = {
    connectivity: "confirmed", provider_status: "live", passive_reconciliation: "unsupported",
    provider_progress_age_minutes: null, inactivity_age_minutes: 1, busy_age_minutes: null,
  };
  const unknown: CloudStatus = { ...confirmed, connectivity: "unknown", provider_status: "unknown" };
  const monitor: CloudMonitor = {
    state: "live", passive: false, disconnected: false, stream_generation: identity.generation,
    since: chat.now - 60_000, last_event: chat.now, last_activity: null, activity: null,
    last_check: chat.now, last_busy: null, transport_error: null, warned: false,
  };
  Object.assign(snapshot.thread, { cloud: true, backend: "codex", profile: "edit_in_worktree",
    cloud_monitor: monitor, cloud_status: unknown, session_id: "fixture" });
  const event = { ...identity, kind: "cloud_monitor" as const, session_id: "fixture", monitor, cloud_status: confirmed };
  emit(event);
  deliver();
  await settle();
  // A stream can start without a provider item. The check and event are not progress.
  expect(target.textContent).toContain("Live stream");
  expect(target.textContent).toContain("Last Codex progress unknown");
  emit({ ...identity, kind: "status", status: "working", cloud_status: unknown });
  await settle();
  expect(target.textContent).toContain("Cloud status unknown");
  emit({ ...event, monitor: { ...monitor, stream_generation: identity.generation - 1 } });
  await settle();
  expect(target.textContent).not.toContain("Live stream");
  emit({ ...event, monitor: { ...monitor, passive: true, last_activity: chat.now + 1,
    activity: "File change", last_busy: -1, last_check: 0 } });
  await settle();
  expect(target.textContent).toContain("Local monitor only");
  expect(target.textContent).toContain("Last Codex progress unknown");
  expect(target.textContent).not.toMatch(/Live stream|Interrupt|Busy confirmed|File change|Invalid Date/);
});

it("shows lost Codex progress on open and only drafts a recovery prompt", async () => {
  const { snapshot, deliver } = open(true);
  snapshot.thread.cloud = true;
  snapshot.thread.backend = "codex";
  snapshot.thread.profile = "edit_in_worktree";
  const send = vi.spyOn(api, "threadSend");
  emit({ ...identity, kind: "cloud_monitor", session_id: "example-task", monitor: {
    state: "stale", since: 1, last_event: 2, last_activity: 2, activity: "Assistant message",
    last_check: 3, last_busy: null, transport_error: 4, disconnected: true, warned: true,
  } });
  deliver();
  await settle();
  expect(target.textContent).toContain("Stale · status unknown");
  expect(target.textContent).toContain("example-task");
  expect(target.textContent).not.toContain("Busy confirmed");
  [...target.querySelectorAll("button")].find(b => b.textContent.includes("Draft summary"))!.click();
  await settle();
  expect(target.querySelector("textarea")?.value).toContain("summarize the previous turn");
  expect(send).not.toHaveBeenCalled();
  const textarea = target.querySelector("textarea")!;
  textarea.value = "";
  textarea.dispatchEvent(new Event("input"));
  emit({ ...identity, kind: "cloud_monitor", session_id: "example-task", monitor: {
    state: "completed", since: 5, last_event: 8, last_activity: 7, activity: "Assistant message",
    last_check: 5, last_busy: 6, transport_error: 4, disconnected: false, warned: false,
  } });
  await settle();
  expect(target.textContent).toContain("Busy confirmed");
  expect(target.textContent).not.toContain("No passive reconnect");
});

it("keeps live worker progress and the draft when a delayed older page commits", async () => {
  const { get, snapshot, deliver } = open(true);
  snapshot.has_older = true;
  deliver();
  await settle();
  const older = deferred<Snapshot>();
  get.mockReturnValueOnce(older.promise);
  const field = target.querySelector("textarea")!;
  field.value = "keep typing";
  field.dispatchEvent(new Event("input", { bubbles: true }));
  [...target.querySelectorAll("button")].find(b => b.textContent === "Load older messages")!.click();
  expect(get).toHaveBeenLastCalledWith(identity.thread_id, 2 * PAGE);
  emit({ ...identity, kind: "activity", text: "latest command" });
  emit({ ...identity, kind: "plan", plan: [{ text: "latest step", status: "in_progress" }] });
  const check = () => {
    expect(target.querySelector(".working")?.textContent).toContain("latest command");
    expect(target.querySelector(".plan")?.textContent).toContain("latest step");
    expect(target.querySelector("textarea")?.value).toBe("keep typing");
  };
  await settle();
  check();
  older.resolve({ ...snapshot, has_older: false, thread: { ...snapshot.thread, last_activity: "old command",
    plan: [{ text: "old step", status: "pending" }] } });
  await vi.advanceTimersByTimeAsync(350);
  check();
  expect(target.textContent).not.toContain("Load older messages");
  expect(get.mock.calls).toEqual([["worker", PAGE], ["worker", 0], ["worker", PAGE * 2]]);
});

it.each(["event first", "snapshot first"])("renders one keyed assistant row when the completion races opening (%s)", async order => {
  const item: Item = { id: "final", thread_id: identity.thread_id, kind: "assistant", text: "persisted answer",
    created_at: 1, label: "Worker", data: null, status: null, ref: null };
  const { deliver, get } = open(true, [item]);
  const complete = () => emit({ ...identity, kind: "item", item: { ...item, text: "older event" } });
  emit({ ...identity, kind: "delta", text: "partial", message_id: item.id });
  if (order === "event first") complete();
  deliver();
  await settle();
  const rows = () => target.querySelectorAll('[data-item="final"]');
  expect(rows()).toHaveLength(1);
  expect(rows()[0].textContent).toContain("persisted answer");
  expect(target.querySelector(".assistant.live")).toBeNull();
  if (order === "snapshot first") {
    complete();
    await settle();
    expect(rows()).toHaveLength(1);
    expect(rows()[0].textContent).toContain("persisted answer");
  }
  emit({ ...identity, kind: "item_updated", item: { ...item, text: "edited answer" } });
  complete();
  await vi.advanceTimersByTimeAsync(350);
  expect(rows()).toHaveLength(1);
  expect(rows()[0].textContent).toContain("edited answer");
  expect(get.mock.calls).toEqual([["worker", PAGE], ["worker", 0]]);
});

for (const status of ["failed", "usage_limit"] as const) {
  it.each([[true, true], [true, false], [false, true], [false, false]])(
    `checks Resume against the registry after ${status} (snapshot=%s, registered=%s)`, async (running, registered) => {
      const { deliver, registry, probe, get } = open(running);
      emit({ ...identity, kind: "status", status, error: "turn ended" });
      deliver();
      await settle();
      expect(target.textContent).toContain("turn ended");
      expect(probe).toHaveBeenCalledExactlyOnceWith("worker");
      expect(resume()).toBeUndefined();
      registry.resolve(registered);
      await vi.advanceTimersByTimeAsync(350);
      expect(!!resume()).toBe(!registered);
      if (!registered) expect(resume()?.disabled).toBe(false);
      expect(get.mock.calls).toEqual([["worker", PAGE], ["worker", 0]]);
    },
  );

  it(`keeps a process exit authoritative over a delayed ${status} probe`, async () => {
    const { deliver, registry } = open(true);
    emit({ ...identity, kind: "status", status });
    deliver();
    await settle();
    emit({ ...identity, kind: "process", running: false });
    registry.resolve(true);
    await settle();
    expect(resume()?.disabled).toBe(false);
  });

  it(`keeps Resume hidden when a new registration overtakes a ${status} probe`, async () => {
    const { deliver, registry } = open(false);
    emit({ ...identity, kind: "status", status });
    deliver();
    await settle();
    emit({ ...identity, kind: "process", generation: 8, running: true });
    registry.resolve(false);
    await settle();
    expect(resume()).toBeUndefined();
    expect(target.querySelector("textarea")?.placeholder).toBe("Message the worker…");
  });
}

it("keeps cached Claude web actions disabled until a verified receipt replaces the preview", async () => {
  vi.useFakeTimers();
  const page = deferred<Snapshot>();
  const cached = {
    thread: {
      id: identity.thread_id, project_id: identity.project_id, account_id: identity.account_id,
      generation: identity.generation, kind: "worker", backend: "claude", cloud: true,
      title: "Cloud work", profile: "edit_in_worktree", status: "cloud_pending", session_id: "session_cached123",
    },
    running: false, items: [], decisions: [], revision: "old", has_older: false,
  } as unknown as Snapshot;
  historyCache.put(identity.thread_id, cached, JSON.stringify([null, null, null]));
  const current = { ...cached, revision: "fresh", thread: { ...cached.thread, session_id: "session_verified123" } };
  vi.spyOn(api, "threadGet").mockReturnValueOnce(page.promise).mockResolvedValue(current);
  const openWeb = vi.spyOn(api, "openClaudeCloud").mockResolvedValue(undefined);
  component = mount(ThreadView, { target, props: { id: identity.thread_id } });
  flushSync();
  const button = (text: string) => [...target.querySelectorAll("button")].find(b => b.textContent.includes(text));
  expect(button("Open on Claude")?.disabled).toBe(true);
  expect(button("Check GitHub delivery")?.disabled).toBe(true);
  button("Open on Claude")!.click();
  expect(openWeb).not.toHaveBeenCalled();
  page.resolve(current);
  await settle();
  expect(button("Open on Claude")?.disabled).toBe(false);
  expect(button("Check GitHub delivery")?.disabled).toBe(false);
  expect(button("Switch account")).toBeUndefined();
  expect(resume()).toBeUndefined();
  button("Open on Claude")!.click();
  expect(openWeb).toHaveBeenCalledExactlyOnceWith("session_verified123");
});
