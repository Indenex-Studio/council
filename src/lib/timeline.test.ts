// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { api, type ProjectChat, type ThreadView } from "./api.svelte";
import { forgetHistory, historyCache, HistoryCache } from "./historyCache";
import { chat, groupDraft } from "./chat.svelte";
import { anchor, draftFor, PAGE, Timeline } from "./timeline.svelte";

const listeners = vi.hoisted(() => new Map<string, (e: unknown) => void>());
vi.mock("./api.svelte", () => ({
  api: { chatSetProject: vi.fn(), replyRetry: vi.fn(), chatsRecent: vi.fn(async () => []), accountLimits: async () => [], groupPost: vi.fn(), groupRun: vi.fn(), chatGet: vi.fn(), projectChat: vi.fn(), threadGet: vi.fn(), threadRunning: vi.fn() },
  onEvent: async (name: string, cb: (e: unknown) => void) => {
    listeners.set(name, cb);
    return () => listeners.delete(name);
  },
}));

beforeEach(() => {
  forgetHistory(null);
  vi.clearAllMocks();
});

const project = (id: string, owner = id) => ({
  coordinator: { id, project_id: owner }, items: [], decisions: [], has_older: true, revision: "r1",
} as unknown as ProjectChat);

it("a late tail cannot overwrite an expanded history or a new visit", async () => {
  let finish!: (v: ProjectChat) => void;
  const pending = new Promise<ProjectChat>(resolve => finish = resolve);
  const get = vi.mocked(api.projectChat).mockReturnValueOnce(pending).mockResolvedValueOnce(project("new", "A"));
  const timeline = new Timeline<ProjectChat>("A", false, () => undefined);
  const first = timeline.refresh();
  await timeline.older();
  finish(project("old"));
  await first;
  expect(get.mock.calls.slice(-2)).toEqual([["A", PAGE], ["A", PAGE * 2]]);
  expect(timeline.view?.coordinator?.id).toBe("new");
  timeline.event({ kind: "delta", thread_id: "old", text: "foreign" });
  timeline.event({ kind: "delta", thread_id: "new", text: "stream" });
  expect(timeline.live).toEqual({ new: "stream" });

  get.mockResolvedValueOnce(project("stale"));
  const detached = new Timeline<ProjectChat>("A", false, () => undefined);
  detached.start()();
  await Promise.resolve();
  expect(detached.view?.coordinator?.id).toBe("new");
  expect(get).toHaveBeenLastCalledWith("A", PAGE * 2, "r1");
});

it("shows a worker timeline before Git and merges only its metadata", async () => {
  const worker = { thread: { id: "W" }, items: [], dirty: null } as unknown as ThreadView;
  let finish!: (v: ThreadView) => void;
  const git = new Promise<ThreadView>(resolve => finish = resolve);
  const get = vi.mocked(api.threadGet).mockResolvedValueOnce(worker).mockReturnValueOnce(git);
  const timeline = new Timeline<ThreadView>("W", true, () => undefined);
  await timeline.refresh();
  expect(get.mock.calls).toEqual([["W", PAGE], ["W", 0]]);
  expect(timeline.view?.thread.id).toBe("W");
  expect(timeline.gitReady).toBe(false);
  timeline.event({ kind: "activity", thread_id: "W", text: "reading" });
  finish({ ...worker, dirty: true });
  await vi.waitFor(() => expect(timeline.gitReady).toBe(true));
  expect(timeline.view?.dirty).toBe(true);
  expect(timeline.view?.thread.last_activity).toBe("reading");
});

it("retains image and text drafts only for the owning conversation", () => {
  const d = draftFor("project:A");
  d.text = "draft";
  d.pending.push({ id: "image", url: "data:" });
  expect(draftFor("project:B").pending).toEqual([]);
  expect(draftFor("thread:A").text).toBe("");
  expect(draftFor("project:A")).toBe(d);
});

it("keeps the first visible message at the same offset on prepend", () => {
  const s = document.createElement("div");
  document.body.append(s);
  const item = document.createElement("div");
  item.dataset.item = "visible";
  s.append(item);
  let top = 15;
  item.getBoundingClientRect = () => new DOMRect(0, top, 100, 100);
  const restore = anchor(s);
  top += 300;
  restore?.();
  expect(s.scrollTop).toBe(300);
  s.remove();
});

it("rejects a stale Ask result after switching A → B → A and closing", async () => {
  const view = (id: string, title: string) => ({
    chat: { id, title }, messages: [], seats: [], has_older: true,
  } as unknown as import("./api.svelte").ChatView);
  const get = vi.mocked(api.chatGet);
  let finish!: (v: ReturnType<typeof view>) => void;
  get.mockReturnValueOnce(new Promise(resolve => finish = resolve))
    .mockResolvedValueOnce(view("B", "second"))
    .mockResolvedValueOnce(view("A", "third"));
  const first = chat.open("A");
  await chat.open("B");
  const third = chat.open("A");
  expect(chat.view).toBeNull();
  await third;
  finish(view("A", "stale"));
  await first;
  expect(chat.view?.chat.title).toBe("third");
  get.mockResolvedValueOnce(view("A", "old history"));
  const older = chat.older();
  await chat.open(null);
  await older;
  expect(chat.view).toBeNull();
  expect(get).toHaveBeenLastCalledWith("A", PAGE * 2);
});

it("resumes only the matching seat's unfinished stream after switching away", async () => {
  vi.mocked(api.projectChat).mockResolvedValueOnce(project("A")).mockResolvedValueOnce(project("B")).mockResolvedValueOnce(project("A"));
  const visit = (id: string) => new Timeline<ProjectChat>(id, false, () => undefined);
  const first = visit("A");
  const leave = first.start();
  await vi.waitFor(() => expect(first.view).toBeTruthy());
  const emit = listeners.get("thread-event")!;
  emit({ kind: "delta", thread_id: "A", text: "first" });
  leave();
  const other = visit("B");
  const stop = other.start();
  emit({ kind: "delta", thread_id: "A", text: " second" });
  await vi.waitFor(() => expect(other.view).toBeTruthy());
  expect(other.live).toEqual({});
  stop();
  const back = visit("A");
  const close = back.start();
  await vi.waitFor(() => expect(back.live.A).toBe("first second"));
  emit({ kind: "item", thread_id: "A", item: { thread_id: "A", kind: "assistant", id: "done" } });
  expect(back.live).toEqual({});
  close();
});

function snapshot(id: string, text: string) {
  const v = project(id);
  v.items = [{ id: "last", kind: "assistant", thread_id: id, text, created_at: 1 }] as ProjectChat["items"];
  return v;
}
function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

it("retires only a matching reserved reply when a working seat returns its persisted row", async () => {
  const read = deferred<ProjectChat>();
  const result = snapshot("P", "persisted");
  Object.assign(result.coordinator!, { status: "working", generation: 3 });
  vi.mocked(api.projectChat).mockReturnValueOnce(read.promise);
  const timeline = new Timeline<ProjectChat>("P", false, () => undefined);
  const stop = timeline.start();
  try {
    const emit = listeners.get("thread-event")!;
    const delta = { kind: "delta", thread_id: "P", generation: 3, turn_id: "turn", text: "same" };
    emit({ ...delta, message_id: "last" });
    read.resolve(result);
    await vi.waitFor(() => expect(timeline.verified).toBe(true));
    expect(timeline.live.P).toBeUndefined();
    emit({ ...delta, message_id: "next" });
    emit({ kind: "item", thread_id: "P", generation: 3, item: result.items[0] });
    expect(timeline.live.P).toBe("same");
  } finally { stop(); }
});

it("keeps the newest seat registration and stream across a delayed page and late exit", async () => {
  const read = deferred<ProjectChat>();
  vi.mocked(api.projectChat).mockReturnValueOnce(read.promise);
  const timeline = new Timeline<ProjectChat>("P", false, () => undefined);
  const stop = timeline.start();
  try {
    const emit = listeners.get("thread-event")!;
    const process = (generation: number, running: boolean) =>
      emit({ kind: "process", thread_id: "seat", generation, running });
    process(1, false);
    process(2, true);
    emit({ kind: "delta", thread_id: "seat", text: "new" });
    process(1, false);
    read.resolve({ ...project("seat", "P"), coordinator_running: false });
    await vi.waitFor(() => expect(timeline.verified).toBe(true));
    expect(timeline.view?.coordinator_running).toBe(true);
    expect(timeline.live.seat).toBe("new");
    process(2, false);
    process(2, true);
    expect(timeline.view?.coordinator_running).toBe(false);
    expect(timeline.live.seat).toBeUndefined();
    expect(api.projectChat).toHaveBeenCalledTimes(1);
  } finally {
    stop();
  }
});

it("retains a delayed worktree check after exit and clears a missed exit on reconnect", async () => {
  const worker = { thread: { id: "W" }, items: [], running: true } as unknown as ThreadView;
  const metadata = deferred<ThreadView>();
  vi.mocked(api.threadGet).mockResolvedValueOnce(worker).mockReturnValueOnce(metadata.promise)
    .mockResolvedValueOnce({ ...worker, running: false });
  const timeline = new Timeline<ThreadView>("W", true, () => undefined);
  const stop = timeline.start();
  try {
    await vi.waitFor(() => expect(timeline.verified).toBe(true));
    const emit = listeners.get("thread-event")!;
    emit({ kind: "process", thread_id: "W", generation: 1, running: false });
    metadata.resolve({ ...worker, dirty: true });
    await vi.waitFor(() => expect(timeline.gitReady).toBe(true));
    expect(timeline.view).toMatchObject({ running: false, dirty: true });
    emit({ kind: "delta", thread_id: "W", text: "disconnected" });
    await timeline.refresh();
    expect(timeline.live.W).toBeUndefined();
    expect(new Timeline<ThreadView>("W", true, () => undefined).live.W).toBeUndefined();
  } finally {
    stop();
  }
});

it("rejects previous-run completion during a cold worker read", async () => {
  const worker = {
    thread: { id: "W", generation: 3, status: "working" }, items: [], running: true,
  } as unknown as ThreadView;
  vi.mocked(api.threadGet).mockResolvedValueOnce(worker).mockResolvedValueOnce(worker);
  const timeline = new Timeline<ThreadView>("W", true, () => undefined);
  const loading = timeline.refresh();
  timeline.event({ kind: "status", thread_id: "W", generation: 2, status: "done" });
  timeline.event({ kind: "process", thread_id: "W", generation: 2, running: false });
  await loading;
  expect(timeline.view).toMatchObject({ running: true, thread: { status: "working", generation: 3 } });
});

it("checks process registration after a mid-read failure without reloading history", async () => {
  const worker = { thread: { id: "W" }, items: [], running: true } as unknown as ThreadView;
  const get = vi.mocked(api.threadGet).mockResolvedValueOnce(worker).mockResolvedValueOnce(worker);
  vi.mocked(api.threadRunning).mockResolvedValueOnce(false);
  const timeline = new Timeline<ThreadView>("W", true, () => undefined);
  const loading = timeline.refresh();
  timeline.event({ kind: "status", thread_id: "W", status: "failed" });
  await loading;
  await vi.waitFor(() => expect(timeline.view?.running).toBe(false));
  expect(api.threadRunning).toHaveBeenCalledExactlyOnceWith("W");
  expect(get.mock.calls).toEqual([["W", PAGE], ["W", 0]]);
});

it("merges a worker completion during cached validation without reviving the stream", async () => {
  const worker = {
    thread: { id: "W", status: "working" }, items: [], running: true, revision: "r1",
  } as unknown as ThreadView;
  historyCache.put("W", worker);
  const read = deferred<ThreadView>();
  vi.mocked(api.threadGet).mockReturnValueOnce(read.promise).mockResolvedValueOnce(worker);
  const timeline = new Timeline<ThreadView>("W", true, () => undefined);
  const stop = timeline.start();
  try {
    const emit = listeners.get("thread-event")!;
    const item = { id: "reply", thread_id: "W", kind: "assistant", text: "original" };
    emit({ kind: "delta", thread_id: "W", text: "partial" });
    emit({ kind: "item", thread_id: "W", item });
    emit({ kind: "item_updated", thread_id: "W", item: { ...item, text: "edited" } });
    // A replayed creation must not undo the update during validation.
    emit({ kind: "item", thread_id: "W", item });
    emit({ kind: "status", thread_id: "W", status: "done" });
    read.resolve({ ...worker, unchanged: true });
    await vi.waitFor(() => expect(timeline.verified).toBe(true));
    emit({ kind: "item", thread_id: "W", item });
    expect(timeline.view?.running).toBe(false);
    expect(timeline.view?.items.map(i => i.text)).toEqual(["edited"]);
    expect(timeline.live.W).toBeUndefined();
    const back = new Timeline<ThreadView>("W", true, () => undefined);
    expect(back.view?.items.map(i => i.text)).toEqual(["edited"]);
  } finally {
    stop();
  }
});

it("paints A before IPC on A-B-A and reuses its rows only after a matching revision", async () => {
  const a = snapshot("A", "cached");
  const get = vi.mocked(api.projectChat);
  const check = deferred<ProjectChat>();
  get.mockResolvedValueOnce(a).mockResolvedValueOnce(snapshot("B", "private")).mockReturnValueOnce(check.promise);
  const visit = (id: string) => new Timeline<ProjectChat>(id, false, () => undefined, "session");
  await visit("A").refresh();
  await visit("B").refresh();
  const back = visit("A");
  expect(get).toHaveBeenCalledTimes(2);
  expect(back.view?.items[0].text).toBe("cached");
  const rows = back.view?.items;
  const read = back.refresh();
  expect(back.verified).toBe(false);
  expect(get).toHaveBeenLastCalledWith("A", PAGE, "r1");
  check.resolve({ ...project("A"), unchanged: true, has_older: false });
  await read;
  expect(back.verified).toBe(true);
  expect(back.view?.has_older).toBe(true);
  expect(back.view?.items).toBe(rows);
  expect(get).toHaveBeenCalledTimes(3);
  expect(new Timeline("A", false, () => undefined, "new-session").view).toBeNull();
});

it("gates old approvals, rejects mismatched rows and removes a deleted project mid-read", async () => {
  const initial = snapshot("P", "approval");
  Object.assign(initial.items[0], { kind: "approval", status: "open" });
  historyCache.put("P", initial);
  const get = vi.mocked(api.projectChat);
  const t = new Timeline<ProjectChat>("P", false, () => undefined);
  expect(t.verified).toBe(false);
  expect(t.view?.items).toEqual([]);
  get.mockResolvedValueOnce({ ...snapshot("P", "answered"), revision: "r2" });
  await t.refresh();
  expect(t.view?.items[0].text).toBe("answered");
  const pending = deferred<ProjectChat>();
  get.mockReturnValueOnce(pending.promise);
  const back = new Timeline<ProjectChat>("P", false, () => undefined);
  const stop = back.start();
  forgetHistory({ kind: "project", id: "P" });
  pending.resolve(initial);
  await pending.promise;
  await Promise.resolve();
  expect(back.view).toBeNull();
  expect(historyCache.get("project", "P")).toBeUndefined();
  stop();
  get.mockResolvedValueOnce(snapshot("foreign", "private"));
  const wrong = new Timeline<ProjectChat>("P", false, () => undefined);
  await wrong.refresh();
  expect(wrong.view).toBeNull();
  expect(wrong.error).toMatch(/mismatched/i);
});

it("cannot resurrect an old approval or stream after a newer event during revalidation", async () => {
  const initial = snapshot("P", "first");
  historyCache.put("P", initial);
  const pending = deferred<ProjectChat>();
  vi.mocked(api.projectChat).mockReturnValueOnce(pending.promise);
  const t = new Timeline<ProjectChat>("P", false, () => undefined);
  const stop = t.start();
  const emit = listeners.get("thread-event")!;
  emit({ kind: "delta", thread_id: "P", text: "streaming" });
  expect(t.live.P).toBe("streaming");
  emit({ kind: "item", thread_id: "P", item: { id: "next", kind: "assistant", thread_id: "P", text: "final", created_at: 2 } });
  pending.resolve({ ...initial, items: [], unchanged: true });
  await pending.promise;
  await Promise.resolve();
  expect(t.live.P).toBeUndefined();
  expect(t.view?.items.map(i => i.text)).toEqual(["first", "final"]);
  expect(t.verified).toBe(true);
  stop();
  const revisit = new Timeline<ProjectChat>("P", false, () => undefined);
  expect(revisit.view?.items.at(-1)?.text).toBe("final");
});

it("bounds entries and payload, separates kinds and evicts children of a deleted project", () => {
  const cache = new HistoryCache(2, 4096);
  const worker = { thread: { id: "A", project_id: "A" }, items: [] } as unknown as ThreadView;
  cache.put("A", snapshot("A", "seat"));
  cache.put("A", worker);
  expect(cache.get<ProjectChat>("project", "A")?.items[0].text).toBe("seat");
  cache.put("C", snapshot("C", "another"));
  expect(cache.get("thread", "A")).toBeUndefined();
  expect(cache.get("project", "A")).toBeTruthy();
  cache.put("C", snapshot("C", "x".repeat(5000)));
  expect(cache.get("project", "C")).toBeUndefined();
  cache.put("A", worker);
  cache.forget({ kind: "project", id: "A" });
  expect(cache.get("thread", "A")).toBeUndefined();
  expect(cache.get("project", "A")).toBeUndefined();
  const small = new HistoryCache(12, 1500);
  small.put("a", snapshot("a", "x".repeat(300)));
  small.put("b", snapshot("b", "x".repeat(300)));
  expect(small.get("project", "a")).toBeUndefined();
  expect(small.get("project", "b")).toBeTruthy();
});

it("restores an Ask window immediately and cannot repopulate it after deletion", async () => {
  const view = { chat: { id: "A" }, messages: [{ id: "m", text: "saved", chat_id: "A" }], revision: "r" } as unknown as import("./api.svelte").ChatView;
  const pending = deferred<typeof view>();
  vi.mocked(api.chatGet).mockResolvedValueOnce(view).mockReturnValueOnce(pending.promise);
  await chat.open("A");
  await chat.open(null);
  const reading = chat.open("A");
  expect(chat.view?.messages[0].text).toBe("saved");
  expect(api.chatGet).toHaveBeenLastCalledWith("A", PAGE, "r");
  forgetHistory({ kind: "chat", id: "A" });
  pending.resolve(view);
  await reading;
  expect(chat.view).toBeNull();
  expect(historyCache.get("chat", "A")).toBeUndefined();
});

it("restores a worker without exposing approvals, decisions or another session", async () => {
  const worker = {
    thread: { id: "W", project_id: "P", session_id: "one" }, revision: "w1",
    items: [
      { id: "msg", thread_id: "W", kind: "assistant", text: "answer" },
      { id: "approval", thread_id: "W", kind: "approval", status: "open", text: "sensitive" },
    ],
    decisions: [{ id: "d", thread_id: "W" }], has_older: false,
  } as unknown as ThreadView;
  historyCache.put("W", worker, "one");
  const t = new Timeline<ThreadView>("W", true, () => undefined, "one", "P");
  expect(t.view?.items.map(i => i.text)).toEqual(["answer"]);
  expect(t.view?.decisions).toEqual([]);
  expect(api.threadGet).not.toHaveBeenCalled();
  const check = deferred<ThreadView>();
  vi.mocked(api.threadGet).mockReturnValueOnce(check.promise).mockResolvedValueOnce(worker);
  const done = t.refresh();
  expect(t.verified).toBe(false);
  check.resolve({ ...worker, items: [], unchanged: true, decisions: [] });
  await done;
  expect(t.verified).toBe(true);
  expect(t.view?.items[1].status).toBe("open");
  expect(t.view?.decisions).toEqual([]);
  expect(api.threadGet).toHaveBeenNthCalledWith(1, "W", PAGE, "w1");
  expect(api.threadGet).toHaveBeenNthCalledWith(2, "W", 0);
  expect(new Timeline("W", true, () => undefined, "two", "P").view).toBeNull();
  historyCache.put("W", worker, "one");
  expect(new Timeline("W", true, () => undefined, "one", "foreign").view).toBeNull();
});

it("discards a rejected cached read, including its unverified controls", async () => {
  historyCache.put("lost", snapshot("lost", "cached"));
  const t = new Timeline<ProjectChat>("lost", false, () => undefined);
  vi.mocked(api.projectChat).mockRejectedValueOnce("no project with id lost");
  await t.refresh();
  expect(t.view).toBeNull();
  expect(t.verified).toBe(false);
  expect(historyCache.get("project", "lost")).toBeUndefined();
});

function groupView(id: string, running = false) {
  return {
    chat: { id, kind: "group", project_id: null, association_generation: 0 }, seats: [], messages: [], running_group: running, has_older: true,
  } as unknown as import("./api.svelte").ChatView;
}

it("finishes one idle group post in A after A-B-A-B without touching newer drafts", async () => {
  vi.mocked(api.chatGet).mockImplementation(async id => groupView(id, id === "B"));
  const pending = deferred<void>();
  vi.mocked(api.groupPost).mockReturnValueOnce(pending.promise);
  await chat.open("A");
  const a = draftFor("group:A");
  a.text = "original";
  const first = chat.postGroup("A", "seat-A", false);
  await chat.open("B");
  const b = draftFor("group:B");
  b.text = "B draft";
  await chat.open("A");
  await chat.postGroup("A", "seat-A", false);
  a.text = "new draft";
  await chat.open("B");
  pending.resolve();
  await first;
  expect(api.groupPost).toHaveBeenCalledExactlyOnceWith("A", "original", null, 0, [], expect.any(String));
  expect(api.groupRun).toHaveBeenCalledExactlyOnceWith("A", 1, "seat-A", null, 0);
  expect(a.text).toBe("new draft");
  expect(b.text).toBe("B draft");
  expect(chat.view?.chat.id).toBe("B");
  expect(a.posting).toBe(false);
});

it("does not start a second round for a running group or clear a retyped draft", async () => {
  vi.mocked(api.chatGet).mockResolvedValueOnce(groupView("A"));
  await chat.open("A");
  const draft = draftFor("group:A");
  draft.text = "same";
  const post = chat.postGroup("A", null, true);
  draft.text = "";
  draft.text = "same";
  await post;
  expect(draft.text).toBe("same");
  expect(api.groupRun).not.toHaveBeenCalled();
});

it("keeps failed posts retryable and never runs a deleted group's pending round", async () => {
  vi.mocked(api.chatGet).mockResolvedValueOnce(groupView("A"));
  await chat.open("A");
  const draft = draftFor("group:A");
  draft.text = "retry";
  vi.mocked(api.groupPost).mockRejectedValueOnce("busy");
  await chat.postGroup("A", null, false);
  expect(draft.text).toBe("retry");
  expect(draft.postError).toBe("busy");
  const retry = chat.postGroup("A", null, false);
  forgetHistory({ kind: "chat", id: "A" });
  await retry;
  expect(api.groupPost).toHaveBeenCalledTimes(2);
  expect(api.groupRun).not.toHaveBeenCalled();
});

function seats(id: string): ProjectChat {
  return { ...project(id + "-c", id), reviewer: project(id + "-r", id).coordinator };
}

it.each(["cold", "warm"])("keeps both project seats current across a delayed %s read", async mode => {
  const original = seats("A");
  if (mode === "warm") historyCache.put("A", original);
  const pending = deferred<ProjectChat>();
  const get = vi.mocked(api.projectChat).mockReturnValueOnce(pending.promise);
  const t = new Timeline<ProjectChat>("A", false, () => undefined);
  const read = t.refresh();
  const plan = [{ text: "check", status: "done" }];
  t.event({ kind: "activity", thread_id: "A-c", text: "first" });
  t.event({ kind: "plan", thread_id: "A-r", plan });
  t.event({ kind: "activity", thread_id: "A-r", text: "reviewing" });
  t.event({ kind: "activity", thread_id: "A-c", text: "latest" });
  t.event({ kind: "activity", thread_id: "B-c", text: "foreign" });
  const expected = { coordinator: { last_activity: "latest" }, reviewer: { last_activity: "reviewing", plan } };
  if (mode === "warm") expect(t.view).toMatchObject(expected);
  else expect(t.view).toBeNull();
  pending.resolve({ ...original, unchanged: mode === "warm" });
  await read;
  expect(t.view).toMatchObject(expected);
  expect(t.view?.items).toBe(original.items);
  expect(historyCache.get("project", "A")).toMatchObject(expected);
  expect(get).toHaveBeenCalledTimes(1);
  get.mockResolvedValueOnce(original);
  await t.refresh();
  expect(t.view?.coordinator?.last_activity).toBeUndefined();
  expect(t.view?.reviewer?.plan).toBeUndefined();
});

it("isolates offscreen seat progress on A-B-A and ignores a disposed read and replaced seat", async () => {
  const a = seats("A");
  const b = seats("B");
  historyCache.put("A", a);
  historyCache.put("B", b);
  const late = deferred<ProjectChat>();
  const current = deferred<ProjectChat>();
  const replacement = deferred<ProjectChat>();
  const get = vi.mocked(api.projectChat).mockReturnValueOnce(late.promise)
    .mockReturnValueOnce(current.promise).mockReturnValueOnce(replacement.promise);
  const first = new Timeline<ProjectChat>("A", false, () => undefined);
  const leave = first.start();
  const emit = (thread_id: string, text: string) => listeners.get("thread-event")!({ kind: "activity", thread_id, text });
  emit("A-c", "initial");
  leave();
  const second = new Timeline<ProjectChat>("B", false, () => undefined);
  const stop = second.start();
  emit("B-r", "B only");
  const before = second.view;
  emit("A-c", "offscreen");
  emit("A-r", "reviewing");
  expect(second.view).toBe(before);
  current.resolve(b);
  await current.promise;
  expect(second.view?.reviewer?.last_activity).toBe("B only");
  expect(second.view?.coordinator?.last_activity).toBeUndefined();
  stop();
  const back = new Timeline<ProjectChat>("A", false, () => undefined);
  const finish = back.start();
  expect(back.view?.coordinator?.last_activity).toBe("offscreen");
  expect(back.view?.reviewer?.last_activity).toBe("reviewing");
  expect(back.view?.items).toBe(a.items);
  emit("A-r", "old seat");
  emit("replacement", "new seat");
  expect(back.view?.reviewer?.last_activity).toBe("old seat");
  replacement.resolve({ ...a, reviewer: project("replacement", "A").coordinator });
  await replacement.promise;
  late.resolve(a);
  await late.promise;
  emit("A-r", "obsolete");
  expect(back.view?.reviewer?.last_activity).toBe("new seat");
  expect(historyCache.get<ProjectChat>("project", "A")?.reviewer?.last_activity).toBe("new seat");
  expect(get.mock.calls).toEqual([["A", PAGE, "r1"], ["B", PAGE, "r1"], ["A", PAGE, "r1"]]);
  finish();
});

it.each(["cold", "warm"])("merges newer plan and activity over a delayed %s worker snapshot", async mode => {
  const worker = {
    thread: { id: "W", project_id: "P", last_activity: "stale", plan: [] },
    items: [], decisions: [], revision: "r", has_older: false,
  } as unknown as ThreadView;
  if (mode === "warm") historyCache.put("W", worker);
  const pending = deferred<ThreadView>();
  const get = vi.mocked(api.threadGet).mockReturnValueOnce(pending.promise).mockResolvedValueOnce(worker);
  const t = new Timeline<ThreadView>("W", true, () => undefined);
  const read = t.refresh();
  const plan = [{ text: "test", status: "done" }];
  t.event({ kind: "activity", thread_id: "W", text: "first" });
  t.event({ kind: "plan", thread_id: "W", plan });
  t.event({ kind: "activity", thread_id: "W", text: "latest" });
  t.event({ kind: "activity", thread_id: "other", text: "foreign" });
  pending.resolve({ ...worker, unchanged: mode === "warm" });
  await read;
  expect(t.view?.thread).toMatchObject({ last_activity: "latest", plan });
  expect(historyCache.get<ThreadView>("thread", "W")?.thread).toMatchObject({ last_activity: "latest", plan });
  get.mockResolvedValueOnce({ ...worker, thread: { ...worker.thread, last_activity: "later snapshot" } });
  await t.refresh();
  expect(t.view?.thread).toMatchObject({ last_activity: "later snapshot", plan: [] });
});

it("retains the visible window after failed full history and retries a page and full history", async () => {
  const view = groupView("A");
  const get = vi.mocked(api.chatGet).mockResolvedValueOnce(view)
    .mockRejectedValueOnce("temporary failure")
    .mockResolvedValueOnce(view)
    .mockRejectedValueOnce("retry full")
    .mockResolvedValueOnce({ ...view, has_older: false });
  await chat.open("A");
  await chat.older(undefined, true);
  expect(chat.view).toBe(view);
  expect(chat.loading).toBe(false);
  expect(chat.error).toBe("temporary failure");
  await chat.older();
  expect(chat.error).toBeNull();
  expect(get).toHaveBeenLastCalledWith("A", PAGE * 2);
  await chat.older(undefined, true);
  await chat.older(undefined, true);
  expect(get.mock.calls.map(call => call[1])).toEqual([PAGE, undefined, PAGE * 2, undefined, undefined]);
  expect(chat.view?.has_older).toBe(false);
  expect(chat.error).toBeNull();
});

it("ignores late history failures after switching and drops deleted chats on expansion", async () => {
  const pending = deferred<ReturnType<typeof groupView>>();
  const get = vi.mocked(api.chatGet).mockResolvedValueOnce(groupView("A"))
    .mockReturnValueOnce(pending.promise.then(() => { throw new Error("late failure"); }))
    .mockResolvedValueOnce(groupView("B")).mockRejectedValueOnce("no chat with id B");
  await chat.open("A");
  const full = chat.older(undefined, true);
  await chat.open("B");
  pending.resolve(groupView("A"));
  await full;
  expect(chat.view?.chat.id).toBe("B");
  expect(chat.error).toBeNull();
  await chat.older();
  expect(get).toHaveBeenLastCalledWith("B", PAGE * 2);
  expect(chat.view).toBeNull();
  expect(historyCache.get("chat", "B")).toBeUndefined();
});

it("rolls back the project page size after a failed full-history jump", async () => {
  const get = vi.mocked(api.projectChat).mockResolvedValueOnce(project("P"))
    .mockRejectedValueOnce("temporary failure").mockResolvedValueOnce(project("P"));
  const t = new Timeline<ProjectChat>("P", false, () => undefined);
  await t.refresh();
  await t.older(true);
  expect(t.view?.has_older).toBe(true);
  await t.older();
  expect(get).toHaveBeenLastCalledWith("P", PAGE * 2);
  expect(t.error).toBe("");
});

it("clears finished out-of-window retries immediately and keeps a newer stream during a delayed read", async () => {
  vi.useFakeTimers();
  try {
    await chat.init();
    const emit = listeners.get("chat-event")!;
    const view = groupView("A");
    const pending = deferred<typeof view>();
    vi.mocked(api.chatGet).mockResolvedValueOnce(view).mockReturnValueOnce(pending.promise);
    await chat.open("A");
    const event = { chat_id: "A", message_id: "older" };
    emit({ ...event, kind: "delta", text: "previous" });
    emit({ ...event, kind: "activity", text: "previous step" });
    emit({ ...event, kind: "finished" });
    expect(chat.live.older).toBeUndefined();
    expect(chat.activity.older).toBeUndefined();
    await chat.retry("older");
    emit({ ...event, kind: "delta", text: "retry" });
    emit({ ...event, kind: "activity", text: "new step" });
    pending.resolve(view);
    await vi.waitFor(() => expect(chat.loading).toBe(false));
    expect(chat.live.older).toBe("retry");
    expect(chat.activity.older).toBe("new step");
    await chat.open(null);
    emit({ ...event, kind: "finished" });
    expect(chat.live.older).toBeUndefined();
    expect(chat.activity.older).toBeUndefined();
  } finally {
    vi.useRealTimers();
  }
});

function linkedView(project: string | null) {
  const v = groupView("G");
  v.chat.project_id = project;
  v.chat.association_generation = project === "A" ? 1 : 2;
  v.revision = "revision-" + project;
  return v;
}

it("does not expose a previous project's warm group or send until association is verified", async () => {
  const check = deferred<ReturnType<typeof linkedView>>();
  const get = vi.mocked(api.chatGet).mockResolvedValueOnce(linkedView("A")).mockReturnValueOnce(check.promise);
  await chat.open("G", "A");
  groupDraft("G", "A").text = "private to A";
  const opening = chat.open("G", "B");
  expect(chat.view).toBeNull();
  expect(get).toHaveBeenLastCalledWith("G", PAGE);
  expect(groupDraft("G", "B").text).toBe("");
  groupDraft("G", "B").text = "post to B";
  await chat.postGroup("G", null, false);
  expect(api.groupPost).not.toHaveBeenCalled();
  check.resolve(linkedView("B"));
  await opening;
  await chat.postGroup("G", "seat-B", false);
  expect(api.groupPost).toHaveBeenCalledExactlyOnceWith("G", "post to B", "B", 2, [], expect.any(String));
  expect(api.groupRun).toHaveBeenCalledExactlyOnceWith("G", 1, "seat-B", "B", 2);
  expect(groupDraft("G", "A").text).toBe("private to A");
});

it("disables a same-project preview and rejects a revalidation for a different association", async () => {
  const check = deferred<ReturnType<typeof linkedView>>();
  const get = vi.mocked(api.chatGet).mockResolvedValueOnce(linkedView("A")).mockReturnValueOnce(check.promise);
  await chat.open("G", "A");
  await chat.open(null);
  const opening = chat.open("G", "A");
  expect(chat.view?.chat.project_id).toBe("A");
  expect(get).toHaveBeenLastCalledWith("G", PAGE, "revision-A");
  groupDraft("G", "A").text = "do not send";
  await chat.postGroup("G", null, false);
  expect(chat.contextReady).toBe(false);
  check.resolve(linkedView(null));
  await opening;
  expect(chat.view).toBeNull();
  expect(historyCache.get("chat", "G", "A")).toBeUndefined();
  expect(api.groupPost).not.toHaveBeenCalled();
});

it("evicts before relink, ignores a late read and waits for fresh destination context", async () => {
  const old = deferred<ReturnType<typeof linkedView>>();
  const next = deferred<ReturnType<typeof linkedView>>();
  const link = deferred<void>();
  vi.mocked(api.chatSetProject).mockReturnValueOnce(link.promise);
  vi.mocked(api.chatGet).mockResolvedValueOnce(linkedView("A")).mockReturnValueOnce(old.promise).mockReturnValueOnce(next.promise);
  await chat.open("G", "A");
  const reload = chat.reload();
  const relink = chat.relink("G", "B");
  expect(api.chatSetProject).toHaveBeenCalledExactlyOnceWith("G", "B", "A", 1);
  expect(chat.view).toBeNull();
  expect(historyCache.get("chat", "G", "A")).toBeUndefined();
  old.resolve(linkedView("A"));
  await reload;
  expect(chat.view).toBeNull();
  link.resolve();
  expect(await relink).toBe(true);
  const opening = chat.open("G", "B");
  expect(chat.view).toBeNull();
  next.resolve(linkedView("B"));
  await opening;
  expect(chat.view?.chat.project_id).toBe("B");
});

it("keeps a pending post and its round scoped to A when switching to another chat", async () => {
  const posted = deferred<void>();
  vi.mocked(api.groupPost).mockReturnValueOnce(posted.promise);
  vi.mocked(api.chatGet).mockResolvedValueOnce(linkedView("A")).mockResolvedValueOnce(groupView("other"));
  await chat.open("G", "A");
  const draft = groupDraft("G", "A");
  draft.text = "first";
  const send = chat.postGroup("G", null, false);
  expect(await chat.relink("G", null)).toBe(false);
  expect(api.chatSetProject).not.toHaveBeenCalled();
  await chat.open("other");
  draft.text = "next";
  posted.resolve();
  await send;
  expect(api.groupRun).toHaveBeenCalledExactlyOnceWith("G", 1, null, "A", 1);
  expect(draft.text).toBe("next");
  expect(chat.view?.chat.id).toBe("other");
});

it.each(["active", "away", "snapshot"])("cancels a pending round on a confirmed relink (%s)", async mode => {
  vi.useFakeTimers();
  try {
    await chat.init();
    const posted = deferred<void>();
    vi.mocked(api.groupPost).mockReturnValueOnce(posted.promise);
    const get = vi.mocked(api.chatGet).mockResolvedValueOnce(linkedView("A"));
    await chat.open("G", "A");
    const draft = groupDraft("G", "A");
    draft.text = "post";
    const sending = chat.postGroup("G", "seat-A", false);
    draft.text = "newer draft";
    if (mode === "snapshot") {
      get.mockResolvedValueOnce(linkedView("B"));
      await chat.reload();
    } else {
      if (mode === "away") await chat.open(null);
      const moved = listeners.get("chat-relinked")!;
      moved({ chat_id: "G", project_id: "B" });
      moved({ chat_id: "G", project_id: "A" });
    }
    expect(chat.contextReady).toBe(false);
    expect(chat.view).toBeNull();
    expect(historyCache.get("chat", "G", "A")).toBeUndefined();
    posted.resolve();
    await sending;
    expect(api.groupRun).not.toHaveBeenCalled();
    expect(draft.text).toBe("newer draft");
    expect(draft.posting).toBe(false);
    expect(draft.postError).toContain("changed projects");
  } finally {
    vi.useRealTimers();
  }
});

it.each(["reject", "accept", "finish"])("preserves intervening stream events on retry %s", async outcome => {
  vi.useFakeTimers();
  try {
    await chat.init();
    const emit = listeners.get("chat-event")!;
    const event = { chat_id: "ask", message_id: "running" };
    emit({ ...event, kind: "delta", text: "prefix" });
    emit({ ...event, kind: "activity", text: "reading" });
    const pending = deferred<void>();
    vi.mocked(api.replyRetry).mockReturnValueOnce(pending.promise.then(() => {
      if (outcome === "reject") throw new Error("still running");
    }));
    const retry = chat.retry("running");
    await chat.retry("running");
    expect(api.replyRetry).toHaveBeenCalledTimes(1);
    expect(chat.live.running).toBe("prefix");
    expect(chat.activity.running).toBe("reading");
    emit({ ...event, kind: "delta", text: " suffix" });
    emit({ ...event, kind: "activity", text: "writing" });
    if (outcome === "finish") {
      emit({ ...event, kind: "finished" });
      emit({ ...event, kind: "delta", text: "new attempt" });
    }
    pending.resolve();
    await retry;
    expect(chat.live.running).toBe(outcome === "reject" ? "prefix suffix" : outcome === "finish" ? "new attempt" : " suffix");
    expect(chat.activity.running).toBe(outcome === "finish" ? undefined : "writing");
  } finally {
    vi.useRealTimers();
  }
});

it.each(["chat", "project"] as const)("removing one %s preserves other active and offscreen replies", async kind => {
  vi.useFakeTimers();
  try {
    await chat.init();
    const emit = listeners.get("chat-event")!;
    const stream = (id: string) => {
      const event = { chat_id: id, message_id: id };
      emit({ ...event, kind: "delta", text: id });
      emit({ ...event, kind: "activity", text: "reading " + id });
    };
    const pending = deferred<ReturnType<typeof groupView>>();
    vi.mocked(api.chatGet).mockResolvedValueOnce(linkedView("A")).mockReturnValueOnce(pending.promise);
    await chat.open("G", "A");
    stream("G");
    stream("offscreen");
    const opening = chat.open("other");
    stream("other");
    forgetHistory({ kind, id: kind === "chat" ? "G" : "A" });
    pending.resolve(groupView("other"));
    await opening;
    expect(chat.view?.chat.id).toBe("other");
    // A late delta or activity after the backend deletion cannot recreate it.
    stream("G");
    expect(chat.live.G).toBeUndefined();
    expect(chat.activity.G).toBeUndefined();
    expect(chat.live.other).toBe("other");
    expect(chat.activity.other).toBe("reading other");
    forgetHistory({ kind: "chat", id: "other" });
    expect(chat.view).toBeNull();
    stream("other");
    expect(chat.live.other).toBeUndefined();
    expect(chat.live.offscreen).toBe("offscreen");
    expect(chat.activity.offscreen).toBe("reading offscreen");
    forgetHistory(null);
    expect(chat.live).toEqual({});
    expect(chat.activity).toEqual({});
  } finally {
    vi.useRealTimers();
  }
});

it("rejects delayed old generations across refresh, cache and stream restoration", async () => {
  const view = seats("A");
  for (const seat of [view.coordinator!, view.reviewer!]) {
    Object.assign(seat, { generation: 3, status: "working", last_activity: "current" });
  }
  historyCache.put("A", view);
  const pending = deferred<ProjectChat>();
  vi.mocked(api.projectChat).mockReturnValueOnce(pending.promise);
  const t = new Timeline<ProjectChat>("A", false, () => undefined);
  const stop = t.start();
  const emit = listeners.get("thread-event")!;
  try {
    for (const thread_id of ["A-c", "A-r"]) {
      const old = { thread_id, project_id: "A", generation: 1 };
      emit({ ...old, generation: 3, kind: "activity", text: "fresh" });
      emit({ ...old, generation: 3, kind: "delta", text: "live" });
      emit({ ...old, kind: "status", status: "idle" });
      emit({ ...old, kind: "delta", text: "obsolete" });
      emit({ ...old, kind: "activity", text: "obsolete" });
      emit({ ...old, kind: "plan", plan: [{ text: "obsolete" }] });
    }
    const expected = { status: "working", last_activity: "fresh" };
    expect(t.view?.coordinator).toMatchObject(expected);
    expect(historyCache.get<ProjectChat>("project", "A")?.reviewer).toMatchObject(expected);
    pending.resolve({ ...view, unchanged: true });
    await pending.promise;
    await Promise.resolve();
    expect(t.verified).toBe(true);
    expect(t.view?.reviewer).toMatchObject(expected);
    expect(t.view?.reviewer?.plan).toBeUndefined();
    expect(t.live).toEqual({ "A-c": "live", "A-r": "live" });
    expect(new Timeline<ProjectChat>("A", false, () => undefined).live).toEqual(t.live);
  } finally { stop(); }
});

it("keeps offscreen status and activity coherent through idle and restart", () => {
  const v = seats("A");
  Object.assign(v.coordinator!, { status: "idle", last_activity: "old", generation: 1, account_id: "a" });
  const listener = new Timeline<ProjectChat>("B", false, () => undefined);
  vi.mocked(api.projectChat).mockResolvedValueOnce(seats("B"));
  listener.start()();
  historyCache.put("A", v);
  const emit = (e: object) => listeners.get("thread-event")!({ project_id: "A", account_id: "a", generation: 2, ...e });
  const seat = () => new Timeline<ProjectChat>("A", false, () => undefined).view?.coordinator;
  emit({ thread_id: "A-c", kind: "status", status: "working" });
  emit({ thread_id: "A-c", kind: "activity", text: "reading" });
  expect(seat()).toMatchObject({ status: "working", last_activity: "reading" });
  emit({ thread_id: "A-c", kind: "status", status: "idle" });
  expect(seat()).toMatchObject({ status: "idle", last_activity: null });
  emit({ thread_id: "A-c", kind: "status", status: "working" });
  expect(seat()).toMatchObject({ status: "working", last_activity: null });
});

it("finishes a cold read despite sustained unrelated item and status traffic", async () => {
  vi.useFakeTimers();
  try {
    const pending = deferred<ProjectChat>();
    const get = vi.mocked(api.projectChat).mockReturnValueOnce(pending.promise);
    const t = new Timeline<ProjectChat>("A", false, () => undefined);
    const read = t.refresh();
    for (let n = 0; n < 10; n++) {
      t.event({ thread_id: "B", kind: "status", status: "working" });
      t.event({ thread_id: "W", thread_kind: "worker", project_id: "A", kind: "status", status: "working" });
      t.event({ thread_id: "B", kind: "item", item: snapshot("B", "foreign").items[0] });
      await vi.advanceTimersByTimeAsync(150);
    }
    pending.resolve(seats("A"));
    await read;
    await vi.advanceTimersByTimeAsync(200);
    expect(get).toHaveBeenCalledTimes(1);
    expect(t.verified).toBe(true);
    expect(t.view?.coordinator?.id).toBe("A-c");
  } finally { vi.useRealTimers(); }
});

it.each([false, true])("coalesces matching traffic without starving verification (warm %s)", async warm => {
  vi.useFakeTimers();
  const initial = snapshot("A", "start");
  if (warm) historyCache.put("A", initial);
  const pending = deferred<ProjectChat>();
  const get = vi.mocked(api.projectChat).mockReturnValueOnce(pending.promise).mockResolvedValueOnce(initial);
  const t = new Timeline<ProjectChat>("A", false, () => undefined);
  const stop = t.start();
  try {
    for (let n = 0; n < 10; n++) {
      listeners.get("decision")!({ decision: { project_id: "A" } });
      t.event({ kind: "item", thread_id: "A", item: { ...initial.items[0], id: String(n), text: "new " + n, created_at: n + 2 } });
      await vi.advanceTimersByTimeAsync(150);
    }
    expect(get).toHaveBeenCalledTimes(1);
    pending.resolve({ ...initial, decisions: [{ id: "old" }] as ProjectChat["decisions"] });
    await vi.advanceTimersByTimeAsync(0);
    expect(t.canAct).toBe(true);
    expect(t.view?.items.at(-1)?.text).toBe("new 9");
    expect(t.view?.decisions).toEqual([]);
    await vi.advanceTimersByTimeAsync(500);
    expect(get).toHaveBeenCalledTimes(2);
  } finally {
    stop();
    vi.useRealTimers();
  }
});

it.each(["ask", "group"] as const)("verifies %s during matching bursts and coalesces completions across navigation", async kind => {
  vi.useFakeTimers();
  const previous = chat.onFinished;
  try {
    await chat.init();
    const emit = listeners.get("chat-event")!;
    const id = "busy-" + kind;
    const view = groupView(id);
    view.chat.kind = kind;
    view.revision = "first";
    if (kind === "group") historyCache.put(id, view);
    const first = deferred<typeof view>(), second = deferred<typeof view>(), third = deferred<typeof view>();
    const get = vi.mocked(api.chatGet).mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise).mockReturnValueOnce(third.promise)
      .mockResolvedValueOnce(groupView("B")).mockResolvedValueOnce({ ...view, revision: "return" });
    const completed = vi.fn();
    chat.onFinished = completed;
    const opening = chat.open(id);
    const burst = async (message_id: string) => {
      for (let n = 0; n < 15; n++) {
        emit({ kind: "changed", chat_id: id });
        emit({ kind: "finished", chat_id: id, message_id });
        if (kind === "group") listeners.get("group-state")!({ chat_id: id, running: false });
        await vi.advanceTimersByTimeAsync(120);
      }
    };
    await burst("one");
    expect(get).toHaveBeenCalledTimes(1);
    expect(chat.contextReady).toBe(false);
    first.resolve({ ...view, unchanged: kind === "group" });
    await opening;
    expect(chat.contextReady).toBe(true);
    expect(chat.view?.revision).toBe("first");
    expect(get).toHaveBeenCalledTimes(2);
    expect(completed).not.toHaveBeenCalled();
    await burst("two");
    expect(get).toHaveBeenCalledTimes(2);
    second.resolve({ ...view, revision: "second" });
    await vi.advanceTimersByTimeAsync(0);
    expect(chat.view?.revision).toBe("second");
    expect(completed).toHaveBeenCalledExactlyOnceWith("one");
    expect(get).toHaveBeenCalledTimes(3);
    await burst("three");
    await chat.open("B");
    await chat.open(id);
    third.resolve({ ...view, revision: "obsolete" });
    await vi.advanceTimersByTimeAsync(500);
    expect(get).toHaveBeenCalledTimes(5);
    expect(chat.view?.revision).toBe("return");
    expect(chat.contextReady).toBe(true);
    expect(completed).toHaveBeenCalledTimes(1);
  } finally {
    chat.onFinished = previous;
    await chat.open(null);
    vi.useRealTimers();
  }
});

it("drops only the deleted project's worker drafts and ignores delayed dictation after reopening", () => {
  const a = draftFor("ThreadView:WA", "A");
  const b = draftFor("ThreadView:WB", "B");
  a.text = "private A";
  b.text = "keep B";
  const append = (before: string, text: string) => before + text;
  const lateA = a.capture(append), lateB = b.capture(append);
  forgetHistory({ kind: "project", id: "A" });
  const reopened = draftFor("ThreadView:WA", "A");
  lateA(" late");
  lateB(" active");
  expect(a.text).toBe("private A");
  expect(reopened.text).toBe("");
  expect(draftFor("ThreadView:WB", "B").text).toBe("keep B active");
});

it("coalesces offscreen bursts, suppresses stale sidebar rows and discards late reads after reset", async () => {
  vi.useFakeTimers();
  try {
    await chat.init();
    await chat.open(null);
    const recent = vi.mocked(api.chatsRecent);
    recent.mockClear();
    type Rows = Awaited<ReturnType<typeof api.chatsRecent>>;
    const rows = (id: string): Rows => [groupView(id).chat];
    const first = deferred<Rows>(), next = deferred<Rows>(), late = deferred<Rows>();
    recent.mockReturnValueOnce(first.promise).mockReturnValueOnce(next.promise)
      .mockReturnValueOnce(late.promise).mockResolvedValueOnce(rows("current"));
    const emit = listeners.get("chat-event")!;
    for (let i = 0; i < 100; i++) emit({ kind: "changed", chat_id: "away" + i });
    expect(recent).toHaveBeenCalledTimes(1);
    forgetHistory({ kind: "chat", id: "stale" });
    first.resolve([...rows("stale"), ...rows("safe")]);
    await vi.advanceTimersByTimeAsync(199);
    expect(chat.recent.map(c => c.id)).toEqual(["safe"]);
    expect(recent).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(recent).toHaveBeenCalledTimes(2);
    next.resolve(rows("latest"));
    await vi.advanceTimersByTimeAsync(0);
    expect(chat.recent[0].id).toBe("latest");
    const old = chat.loadRecent();
    forgetHistory(null);
    await chat.loadRecent();
    late.resolve(rows("private"));
    await old;
    expect(chat.recent[0].id).toBe("current");
  } finally { vi.useRealTimers(); }
});

it.each(["ask", "group"] as const)("keeps the full %s jump anchored with bounded refreshes during a 100-event burst", async kind => {
  vi.useFakeTimers();
  const scroller = document.createElement("div");
  const marker = document.createElement("div");
  marker.dataset.item = "m100";
  scroller.append(marker);
  document.body.append(scroller);
  try {
    await chat.init();
    const id = "expanded-" + kind;
    const view = groupView(id);
    view.chat.kind = kind;
    const row = (n: number) => ({ id: "m" + n, chat_id: id, status: "done", text: "row " + n,
      created_at: n, exchange: Math.floor(n / 2), speaker: n % 2 ? "seat" : "user" } as typeof view.messages[number]);
    const history = Array.from({ length: 1200 }, (_, n) => row(n));
    const full = { ...view, messages: history, has_older: false };
    const hold = deferred<void>();
    const payloads: number[] = [];
    const get = vi.mocked(api.chatGet).mockImplementation(async (_, limit, _known, after, refresh) => {
      if (!after) return limit ? { ...view, messages: history.slice(-limit) } : full;
      const first = payloads.length === 0;
      const messages = first ? [row(1200)] : [{ ...row(1), text: "updated" }, row(1201)];
      payloads.push(messages.length);
      if (first) await hold.promise;
      return { ...full, messages };
    });
    await chat.open(id);
    await chat.older(scroller, true);
    expect(chat.view?.messages).toHaveLength(1200);
    marker.getBoundingClientRect = () => new DOMRect(0, chat.view?.messages[1].text === "updated" ? 85 : 15, 100, 100);
    const emit = listeners.get("chat-event")!;
    for (let i = 0; i < 100; i++) emit({ kind: "changed", chat_id: id });
    emit({ kind: "finished", chat_id: id, message_id: "m1" });
    expect(payloads).toEqual([1]);
    hold.resolve();
    await vi.advanceTimersByTimeAsync(0);
    expect(get.mock.calls.map(call => call[1])).toEqual([PAGE, undefined, PAGE, PAGE]);
    expect(get.mock.calls.slice(2).map(call => call.slice(3, 5))).toEqual([["m1199", []], ["m1200", ["m1"]]]);
    expect(payloads).toEqual([1, 2]);
    expect(chat.view?.messages).toHaveLength(1202);
    expect(chat.view?.messages[1].text).toBe("updated");
    expect(chat.view?.messages[100]).toBe(history[100]);
    expect(chat.view?.messages.at(-1)?.id).toBe("m1201");
    expect(chat.view?.has_older).toBe(false);
    expect(scroller.scrollTop).toBe(70);
    expect(historyCache.get<typeof full>("chat", id)?.messages).toHaveLength(PAGE);
  } finally {
    scroller.remove();
    await chat.open(null);
    vi.useRealTimers();
  }
});

it("catches up in order across multiple forward pages and drops a late page after navigation", async () => {
  const view = groupView("catchup");
  const rows = Array.from({ length: 243 }, (_, n) => ({
    id: String(n), chat_id: view.chat.id, text: String(n), status: "done",
  } as typeof view.messages[number]));
  let end = 100;
  const sizes: number[] = [];
  const last = deferred<typeof view>();
  const get = vi.mocked(api.chatGet).mockImplementation(async (id, limit, _, after) => {
    if (id !== view.chat.id) return groupView(id);
    if (after === "242") return last.promise;
    if (!after) return { ...view, has_older: !!limit, messages: rows.slice(limit ? end - limit : 0, end) };
    const start = Number(after) + 1;
    const messages = rows.slice(start, Math.min(end, start + limit!));
    sizes.push(messages.length);
    return { ...view, messages, has_newer: start + messages.length < end };
  });
  await chat.open(view.chat.id);
  await chat.older(undefined, true);
  end = rows.length;
  await chat.reload();
  await vi.waitFor(() => expect(chat.loading).toBe(false));
  expect(sizes).toEqual([40, 40, 40, 23]);
  expect(chat.view?.messages).toEqual(rows);
  const delayed = chat.reload();
  await chat.open("away");
  last.resolve({ ...view, messages: rows.slice(0, 1), has_newer: true });
  await delayed;
  expect(chat.view?.chat.id).toBe("away");
  expect(get).toHaveBeenCalledTimes(8);
});

it("replaces live text once in an expanded project before the next snapshot", async () => {
  vi.mocked(api.projectChat).mockResolvedValueOnce(project("A"));
  const timeline = new Timeline<ProjectChat>("A", false, () => undefined);
  await timeline.older();
  const item = { id: "final", kind: "assistant", thread_id: "A", text: "reply" } as ProjectChat["items"][number];
  timeline.event({ kind: "delta", thread_id: "A", text: item.text });
  expect(timeline.live.A).toBe(item.text);
  timeline.event({ kind: "item", thread_id: "A", item });
  expect(timeline.live.A).toBeUndefined();
  expect(timeline.view?.items).toEqual([item]);
  timeline.event({ kind: "item", thread_id: "A", item });
  expect(timeline.view?.items).toEqual([item]);
  timeline.active = false;
});

it("binds a Claude web receipt to the verified account and generation without a history reload", async () => {
  const worker = {
    thread: { id: "W", project_id: "P", account_id: "A", backend: "claude", cloud: true, generation: 3, status: "starting", session_id: null },
    items: [], running: false,
  } as unknown as ThreadView;
  vi.mocked(api.threadGet).mockResolvedValueOnce(worker).mockResolvedValueOnce(worker);
  const timeline = new Timeline<ThreadView>("W", true, () => undefined);
  await timeline.refresh();
  const event = { kind: "status", thread_id: "W", status: "cloud_pending", session_id: "session_12345678",
    project_id: "P", account_id: "A", generation: 3 } as const;
  timeline.event({ ...event, generation: 2 });
  timeline.event({ ...event, account_id: "B" });
  expect(timeline.view?.thread.session_id).toBeNull();
  timeline.event(event);
  expect(timeline.view?.thread).toMatchObject({ status: "cloud_pending", session_id: event.session_id });
  expect(timeline.view?.running).toBe(false);
});
