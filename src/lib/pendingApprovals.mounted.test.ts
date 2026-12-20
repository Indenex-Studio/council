// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import WorkersPane from "./WorkersPane.svelte";
import { app } from "./state.svelte";
import { projects } from "./projects.svelte";
import type { Item, Thread, ThreadEvent, WorkerRow } from "./api.svelte";

const events = vi.hoisted(() => {
  Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true });
  return new Map<string, (event: { payload: unknown }) => void>();
});
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: (event: { payload: unknown }) => void) => {
    events.set(name, cb);
    return () => {};
  },
}));

type Args = { id: string; itemId: string; allow: boolean; remember: boolean };
let threads: Record<string, Thread>;
let items: Record<string, Item[]>;
let answers: Args[];
let unexpected: string[];
/** Runs instead of the default "the worker approved it". */
let onAnswer: ((a: Args) => void | Promise<void>) | undefined;
let onRead: ((id: string) => void | Promise<void>) | undefined;
let pane: ReturnType<typeof mount> | undefined;

function worker(id: string, project: string, number: number, extra: Partial<Thread> = {}) {
  threads[id] = {
    id, number, project_id: project, kind: "worker", generation: 4, backend: "claude", cloud: false,
    status: "waiting_for_you", title: "Worker " + id, account_id: "seat", branch: "claude/" + id, worktree_path: "/w/" + id,
    updated_at: number, started_at: null, last_activity: null, profile: "edit_in_worktree",
  } as Thread;
  Object.assign(threads[id], extra);
  items[id] = [];
}
function request(thread: string, id: string, command = "make " + id, extra: Partial<Item> = {}) {
  const item: Item = {
    id, thread_id: thread, kind: "approval", label: "Bash", text: "Reason " + id, ref: "cli-" + id, status: "open", created_at: 1,
    data: { tool: "Bash", input: { command, timeout: 9000 } }, ...extra,
  };
  items[thread].push(item);
  return item;
}
const find = (id: string) => Object.values(items).flat().find(i => i.id === id)!;
const rows = (): WorkerRow[] => structuredClone(Object.values(threads)).map(thread => ({
  thread, project_name: "Project " + thread.project_id, account_name: "Seat one", running: true,
}));
function emit(item: Item) {
  events.get("thread-event")!({ payload: {
    kind: "item_updated", thread_id: item.thread_id, item: structuredClone(item),
  } satisfies ThreadEvent });
}

const requests = () => [...document.querySelectorAll<HTMLElement>("[data-request]")].map(e => e.dataset.request);
const card = (id: string) => document.querySelector<HTMLElement>(`[data-request="${id}"]`)!;
const box = (id: string) => card(id).querySelector<HTMLInputElement>("input[type=checkbox]")!;
const result = (id: string) => document.querySelector(`[data-result="${id}"]`)?.textContent ?? "";
const button = () => [...document.querySelectorAll<HTMLButtonElement>(".pending button")].find(b => b.textContent!.startsWith("Approve selected"))!;
const all = () => [...document.querySelectorAll<HTMLButtonElement>(".pending button")].find(b => b.textContent === "Select all shown")!;
const count = () => document.querySelector("[data-selection]")?.textContent ?? "";
function selectAll() {
  all().click();
  flushSync();
}
function select(...ids: string[]) {
  for (const id of ids) box(id).click();
  flushSync();
}
function open(ids: string[]) {
  projects.workers = rows();
  pane = mount(WorkersPane, { target: document.body });
  flushSync();
  return vi.waitFor(() => expect(requests()).toEqual(ids));
}
const finished = (count: number) => vi.waitFor(() => {
  expect(document.querySelectorAll("[data-result]")).toHaveLength(count);
  expect(document.querySelector(".results")!.textContent).toContain("Dismiss");
}, 4000);

beforeEach(() => {
  threads = {};
  items = {};
  answers = [];
  unexpected = [];
  onAnswer = onRead = undefined;
  vi.mocked(invoke).mockReset().mockImplementation(async (cmd, raw) => {
    const args = raw as Args;
    if (cmd === "workers_list") return rows();
    if (cmd === "thread_get") {
      await onRead?.(args.id);
      return structuredClone({ thread: threads[args.id], running: true, items: items[args.id], decisions: [],
        dirty: null, delivery: null, git_error: null, revision: "r", unchanged: false, has_older: false });
    }
    if (cmd === "thread_answer") {
      answers.push(structuredClone(args));
      if (onAnswer) await onAnswer(args);
      else find(args.itemId).status = "approved";
      return null;
    }
    unexpected.push(cmd);
    throw Error("Unexpected IPC " + cmd);
  });
  app.view = { kind: "project", id: "A", section: "chat" };
});
afterEach(async () => {
  if (pane) await unmount(pane);
  pane = undefined;
  projects.workers = [];
  expect(unexpected).toEqual([]);
});

it("offers only this project's open local command requests, with identity and the full command", async () => {
  worker("a", "A", 1);
  worker("b", "B", 2);
  worker("cloud", "A", 3, { cloud: true });
  worker("seat", "A", 4, { kind: "coordinator" });
  worker("busy", "A", 5, { status: "working" });
  worker("codex", "A", 6, { backend: "codex" });
  const long = "echo start\n" + "x".repeat(5000) + "\necho end";
  request("a", "mine", long);
  request("a", "done", "make done", { status: "approved" });
  request("a", "web", "", { label: "WebFetch", data: { input: { url: "https://example.invalid" } } });
  request("a", "root", "cd /tmp && sudo make install");
  request("a", "outside", "make", { data: { input: { command: "make", dangerouslyDisableSandbox: true } } });
  items.a.push({ ...find("mine"), id: "signoff", kind: "signoff" });
  for (const id of ["b", "cloud", "seat", "busy"]) request(id, "no-" + id);
  request("codex", "exec", "make exec", { label: "commandExecution" });
  request("codex", "network", "make", { label: "commandExecution", data: { input: { command: "make", networkApprovalContext: { host: "example.invalid" } } } });
  request("codex", "grant", "make", { label: "permissions" });
  request("codex", "file", "make", { label: "fileChange" });
  await open(["mine", "exec"]);

  const text = card("mine").textContent!;
  for (const part of ["1. Worker a", "Seat one", "claude/a", "Reason mine", '"timeout": 9000']) expect(text).toContain(part);
  expect(card("mine").querySelector("pre")!.textContent).toBe(long);
  expect(document.querySelector(".pending")!.textContent).toContain("6 other requests need individual review");
  // Nothing is preselected, and nothing can be sent without a selection.
  expect(document.querySelectorAll(".pending input:checked")).toHaveLength(0);
  expect(button().disabled).toBe(true);
  const read = vi.mocked(invoke).mock.calls.filter(c => c[0] === "thread_get").map(c => (c[1] as Args).id);
  expect(new Set(read)).toEqual(new Set(["a", "codex"]));
  expect(answers).toEqual([]);
});

it("drops the list and selection on a project switch, and returns with nothing selected", async () => {
  worker("a", "A", 1);
  worker("b", "B", 2);
  request("a", "one");
  request("b", "two");
  await open(["one"]);
  select("one");
  app.view = { kind: "project", id: "B", section: "chat" };
  flushSync();
  expect(requests()).not.toContain("one");
  await vi.waitFor(() => expect(requests()).toEqual(["two"]));
  expect(box("two").checked).toBe(false);
  app.view = { kind: "thread", id: "a", projectId: "A" };
  flushSync();
  await vi.waitFor(() => expect(requests()).toEqual(["one"]));
  expect(box("one").checked).toBe(false);
  expect(answers).toEqual([]);
});

it("approves only the selected requests, once each and without remembering", async () => {
  worker("a", "A", 1);
  worker("c", "A", 2);
  request("a", "one");
  request("a", "two");
  request("c", "three");
  await open(["one", "two", "three"]);
  select("one", "three");
  expect(button().textContent).toContain("(2)");
  button().click();
  button().click();
  await finished(2);
  expect(answers).toEqual([
    { id: "a", itemId: "one", allow: true, remember: false },
    { id: "c", itemId: "three", allow: true, remember: false },
  ]);
  expect(document.querySelector(".results")!.textContent).toContain("2 of 2 approved");
  await vi.waitFor(() => expect(requests()).toEqual(["two"]));
  expect(box("two").checked).toBe(false);
});

it.each(["answered", "expired", "generation", "account", "content", "project", "status", "unreadable"])(
  "skips a request that went stale after selection (%s) and still answers the next one", async reason => {
    worker("a", "A", 1);
    worker("c", "A", 2);
    request("a", "stale");
    request("c", "good");
    await open(["stale", "good"]);
    select("stale", "good");
    // No event reaches the window: only the check before sending can notice.
    if (reason === "answered") find("stale").status = "denied";
    if (reason === "expired") find("stale").status = "expired";
    if (reason === "generation") threads.a.generation = 5;
    if (reason === "account") threads.a.account_id = "other";
    if (reason === "content") find("stale").data.input.command = "make something-else";
    if (reason === "project") threads.a.project_id = "B";
    if (reason === "status") threads.a.status = "working";
    if (reason === "unreadable") onRead = id => { if (id === "a") throw Error("offline"); };
    button().click();
    await finished(2);
    expect(answers.map(a => a.itemId)).toEqual(["good"]);
    expect(result("stale")).toContain("Skipped");
    expect(result("stale")).toContain("Nothing was sent");
    expect(result("good")).toContain("Approved");
    expect(document.querySelector(".results")!.textContent).toContain("1 of 2 approved");
  });

it("does not carry a selection over to a replacement request", async () => {
  worker("a", "A", 1);
  request("a", "old");
  await open(["old"]);
  select("old");
  find("old").status = "expired";
  request("a", "new", "make old");
  emit(find("old"));
  await vi.waitFor(() => expect(requests()).toEqual(["new"]));
  expect(box("new").checked).toBe(false);
  expect(button().disabled).toBe(true);
  // The same item with other content is also a different request.
  select("new");
  find("new").data.input.command = "make replaced";
  emit(find("new"));
  await vi.waitFor(() => expect(card("new").textContent).toContain("make replaced"));
  expect(box("new").checked).toBe(false);
  expect(answers).toEqual([]);
});

it("reports mixed results per item and never replays a sent answer", async () => {
  worker("a", "A", 1);
  for (const id of ["ok", "error", "denied", "silent"]) request("a", id);
  await open(["ok", "error", "denied", "silent"]);
  select("ok", "error", "denied", "silent");
  onAnswer = ({ itemId }) => {
    if (itemId === "error") throw Error("This worker isn't running");
    if (itemId === "ok") find("ok").status = "approved";
    if (itemId === "denied") find("denied").status = "denied";
    // "silent": queued, but the worker never says it used the answer.
  };
  button().click();
  await finished(4);
  expect(result("ok")).toContain("Approved");
  expect(result("error")).toContain("Failed");
  expect(result("error")).toContain("isn't running");
  expect(result("denied")).toContain("Not approved");
  expect(result("silent")).toContain("hasn't confirmed");
  expect(document.querySelector(".results")!.textContent).toContain("1 of 4 approved");
  // Both are still open, but can only be answered in the worker now.
  await vi.waitFor(() => expect(requests()).toEqual(["error", "silent"]));
  for (const id of ["error", "silent"]) expect(box(id).disabled).toBe(true);
  select("error", "silent");
  button().click();
  expect(answers.map(a => a.itemId)).toEqual(["ok", "error", "denied", "silent"]);
});

it("uses the worker's event as confirmation", async () => {
  worker("a", "A", 1);
  request("a", "one");
  await open(["one"]);
  select("one");
  onAnswer = () => { setTimeout(() => { find("one").status = "approved"; emit(find("one")); }, 20); };
  button().click();
  await finished(1);
  expect(result("one")).toContain("Approved");
  expect(answers).toHaveLength(1);
});

it("never adds a request that arrives during the batch", async () => {
  worker("a", "A", 1);
  request("a", "one");
  request("a", "two");
  await open(["one", "two"]);
  select("one", "two");
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  onAnswer = async ({ itemId }) => {
    if (itemId === "one") await held;
    find(itemId).status = "approved";
  };
  button().click();
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  request("a", "late");
  emit(find("late"));
  await vi.waitFor(() => expect(requests()).toContain("late"));
  expect(box("late").checked).toBe(false);
  expect(box("late").disabled).toBe(true);
  release();
  await finished(2);
  expect(answers.map(a => a.itemId)).toEqual(["one", "two"]);
  await vi.waitFor(() => expect(requests()).toEqual(["late"]));
  expect(box("late").checked).toBe(false);
  expect(find("late").status).toBe("open");
});

it("selects all shown as a one-time snapshot, without approving or adding later arrivals", async () => {
  worker("a", "A", 1);
  worker("c", "A", 2);
  worker("b", "B", 3);
  request("a", "one");
  request("c", "two");
  request("a", "root", "sudo make install");
  request("a", "web", "", { label: "WebFetch", data: { input: { url: "https://example.invalid" } } });
  request("b", "foreign");
  await open(["one", "two"]);
  expect(count()).toContain("0 of 2 selected");
  expect(button().disabled).toBe(true);
  selectAll();
  expect(count()).toContain("2 of 2 selected");
  expect(button().textContent).toContain("(2)");
  expect(all().disabled).toBe(true);
  expect(answers).toEqual([]);

  emit(request("c", "late"));
  await vi.waitFor(() => expect(requests()).toEqual(["one", "two", "late"]));
  expect([box("one").checked, box("two").checked, box("late").checked]).toEqual([true, true, false]);
  expect(count()).toContain("2 of 3 selected");
  button().click();
  await finished(2);
  expect(answers.map(a => a.itemId)).toEqual(["one", "two"]);
  await vi.waitFor(() => expect(requests()).toEqual(["late"]));
  expect(count()).toContain("0 of 1 selected");
  for (const id of ["late", "root", "web", "foreign"]) expect(find(id).status).toBe("open");
});

it("forgets select all on a project switch", async () => {
  worker("a", "A", 1);
  worker("b", "B", 2);
  request("a", "one");
  request("b", "two");
  await open(["one"]);
  selectAll();
  for (const [id, shown] of [["B", "two"], ["A", "one"]]) {
    app.view = { kind: "project", id, section: "chat" };
    flushSync();
    await vi.waitFor(() => expect(requests()).toEqual([shown]));
    expect(count()).toContain("0 of 1 selected");
    expect(button().disabled).toBe(true);
  }
  expect(answers).toEqual([]);
});

it("drops a selected run when its worker restarts, keeping the others", async () => {
  worker("a", "A", 1);
  worker("c", "A", 2);
  request("a", "one");
  request("c", "two");
  await open(["one", "two"]);
  selectAll();
  threads.a.generation = 5;
  projects.workers = rows();
  flushSync();
  await vi.waitFor(() => expect(box("one").checked).toBe(false));
  expect(box("two").checked).toBe(true);
  expect(count()).toContain("1 of 2 selected");
  button().click();
  await finished(1);
  expect(answers.map(a => a.itemId)).toEqual(["two"]);
});

it("leaves failed and unconfirmed answers out of the next select all", async () => {
  worker("a", "A", 1);
  for (const id of ["stale", "ok", "error", "silent"]) request("a", id);
  await open(["stale", "ok", "error", "silent"]);
  selectAll();
  find("stale").status = "expired";
  onAnswer = ({ itemId }) => {
    if (itemId === "error") throw Error("offline");
    if (itemId === "ok") find("ok").status = "approved";
  };
  button().click();
  await finished(4);
  expect(result("stale")).toContain("Skipped");
  expect(result("ok")).toContain("Approved");
  expect(result("error")).toContain("Failed");
  expect(result("silent")).toContain("hasn't confirmed");
  await vi.waitFor(() => expect(requests()).toEqual(["error", "silent"]));
  expect(all().disabled).toBe(true);

  emit(request("a", "new"));
  await vi.waitFor(() => expect(requests()).toEqual(["error", "silent", "new"]));
  onAnswer = undefined;
  selectAll();
  expect(count()).toContain("1 of 1 selected");
  expect([box("error").checked, box("silent").checked, box("new").checked]).toEqual([false, false, true]);
  button().click();
  await finished(1);
  expect(answers.map(a => a.itemId)).toEqual(["ok", "error", "silent", "new"]);
});

it("sends nothing more after leaving the project mid-batch", async () => {
  worker("a", "A", 1);
  request("a", "one");
  request("a", "two");
  await open(["one", "two"]);
  select("one", "two");
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  onAnswer = async () => { await held; find("one").status = "approved"; };
  button().click();
  await vi.waitFor(() => expect(answers).toHaveLength(1));
  app.view = { kind: "project", id: "B", section: "chat" };
  flushSync();
  release();
  await new Promise(resolve => setTimeout(resolve, 50));
  expect(answers.map(a => a.itemId)).toEqual(["one"]);
  expect(find("two").status).toBe("open");
});
