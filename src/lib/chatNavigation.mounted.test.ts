// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import Ask from "../views/Ask.svelte";
import ProjectGroup from "../views/ProjectGroup.svelte";
import { api, type ChatView, type Message } from "./api.svelte";
import { chat, groupDraft } from "./chat.svelte";
import { forgetHistory, historyCache, PAGE } from "./historyCache";
import { app } from "./state.svelte";

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});

const events = vi.hoisted(() => new Map<string, (event: unknown) => void>());
vi.mock("./api.svelte", async original => ({
  ...await original<typeof import("./api.svelte")>(),
  onEvent: async (name: string, cb: (event: unknown) => void) => {
    events.set(name, cb);
    return () => events.delete(name);
  },
}));

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

function view(id: string, project: string | null, generation = 1): ChatView {
  const title = project ? id + " in " + project : id;
  return {
    chat: { id, project_id: project, association_generation: generation, kind: project ? "group" : "ask",
      title, created_at: 1, updated_at: 1 },
    seats: [{ id: "seat", chat_id: id, backend: "claude", account_id: "fixture", label: "Claude",
      role: project ? "group" : "ask", session_id: null }],
    messages: [{ id: id + "-tail", chat_id: id, speaker: "user", text: title + " tail", label: "You",
      seat_id: null, status: "done", created_at: 2, exchange: 2, elapsed_ms: null, error: null }],
    revision: title + generation, unchanged: false, running_group: false, has_older: true,
    latest_summary: null, has_answer: false,
  };
}

const target = document.createElement("main");
HTMLElement.prototype.scrollTo = vi.fn();
let component: ReturnType<typeof mount>;
const button = (label: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === label)!;
const field = () => target.querySelector("textarea")!;
function edit(text: string) {
  flushSync(() => {
    field().value = text;
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
}
const settle = () => vi.advanceTimersByTimeAsync(0);
const move = () => events.get("chat-relinked")!({
  chat_id: "G", previous_project_id: "A", project_id: "B", association_generation: 2,
});

beforeEach(async () => {
  vi.useFakeTimers();
  vi.spyOn(api, "accountLimits").mockResolvedValue([]);
  vi.spyOn(api, "chatsRecent").mockResolvedValue([]);
  await chat.init();
});
afterEach(async () => {
  await unmount(component);
  forgetHistory(null);
  app.view = { kind: "ask" };
  vi.restoreAllMocks();
  vi.useRealTimers();
});

it("drops a mounted cached group on external relink despite a late unchanged response", async () => {
  const a = view("G", "A");
  const stale = deferred<ChatView>();
  const fresh = deferred<ChatView>();
  historyCache.put("G", a, "A");
  groupDraft("G", "A").text = "A only";
  const read = vi.spyOn(api, "chatGet").mockReturnValueOnce(stale.promise).mockReturnValueOnce(fresh.promise);
  const post = vi.spyOn(api, "groupPost").mockResolvedValue(undefined);
  const run = vi.spyOn(api, "groupRun").mockResolvedValue(undefined);
  app.view = { kind: "project", id: "A", section: "group", chat: "G" };
  component = mount(ProjectGroup, { target, props: { chatId: "G" } });
  await settle();
  expect(read).toHaveBeenCalledWith("G", PAGE, a.revision);
  expect(field().value).toBe("A only");
  expect(button("Send").disabled).toBe(true);
  field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
  move();
  await tick();
  expect(target.querySelector(".group")).toBeNull();
  app.view = { kind: "project", id: "B", section: "group", chat: "G" };
  await settle();
  expect(read).toHaveBeenLastCalledWith("G", PAGE);
  stale.resolve({ ...a, messages: [], unchanged: true });
  await settle();
  expect(target.textContent).not.toContain("G in A");
  expect(field()).toBeNull();
  fresh.resolve(view("G", "B", 2));
  await settle();
  expect(field().value).toBe("");
  expect(post).not.toHaveBeenCalled();
  edit("B only");
  button("Send").click();
  await settle();
  expect(post).toHaveBeenCalledExactlyOnceWith("G", "B only", "B", 2, [], expect.any(String));
  expect(run).toHaveBeenCalledExactlyOnceWith("G", 1, null, "B", 2);
});

it.each(["idle", "running", "moved"])("settles a pending group send across G-H-G-H (%s)", async mode => {
  const saved = deferred<void>();
  vi.spyOn(api, "chatGet").mockImplementation(async id => ({
    ...view(id, "A"), running_group: mode === "running" && id === "G",
  }));
  const post = vi.spyOn(api, "groupPost").mockReturnValue(saved.promise);
  const run = vi.spyOn(api, "groupRun").mockResolvedValue(undefined);
  await chat.open("G", "A");
  component = mount(Ask, { target });
  await tick();
  edit("@Claude original");
  button("Send").click();
  await chat.open("H", "A");
  await tick();
  edit("other draft");
  await chat.open("G", "A");
  await tick();
  expect(button("Send").disabled).toBe(true);
  edit("next draft");
  field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
  await chat.open("H", "A");
  if (mode === "moved") move();
  saved.resolve();
  await settle();
  expect(post).toHaveBeenCalledExactlyOnceWith("G", "@Claude original", "A", 1, [], expect.any(String));
  if (mode === "idle") expect(run).toHaveBeenCalledExactlyOnceWith("G", 1, "seat", "A", 1);
  else expect(run).not.toHaveBeenCalled();
  if (mode === "moved") expect(groupDraft("G", "A").postError).toContain("changed projects");
  expect(groupDraft("G", "A").text).toBe("next draft");
  expect(field().value).toBe("other draft");
});

it("doesn't carry a scroll for older messages into the next Ask chat", async () => {
  const pending = deferred<ChatView>();
  historyCache.put("next", view("next", null), "");
  const get = vi.spyOn(api, "chatGet").mockResolvedValueOnce(view("ask", null)).mockReturnValueOnce(pending.promise)
    .mockImplementation(async (id, limit) => ({ ...view(id, null), has_older: limit === PAGE }));
  await chat.open("ask");
  component = mount(Ask, { target });
  await settle();
  const scroll = target.querySelector<HTMLElement>(".scroll")!;
  Object.defineProperty(scroll, "clientHeight", { value: 600 });
  scroll.dispatchEvent(new WheelEvent("wheel", { deltaY: -100 }));
  expect(get).toHaveBeenLastCalledWith("ask", PAGE * 2);
  await chat.open("next");
  await settle();
  expect(target.textContent).toContain("next tail");
  expect(get).toHaveBeenCalledTimes(3);
  expect(get).toHaveBeenLastCalledWith("next", PAGE, "next1");
});

it.each([false, true])("retries an older reply after offscreen completion and a failed expansion (full=%s)", async full => {
  const tail = view("ask", null);
  const old: Message = { ...tail.messages[0], id: "old", speaker: "seat", text: "", seat_id: "seat",
    label: "Claude", exchange: 1, status: "running" };
  const expanded = (status: Message["status"]) => ({ ...tail, has_older: false,
    messages: [{ ...old, status }, ...tail.messages] });
  const get = vi.spyOn(api, "chatGet").mockResolvedValueOnce(expanded("running"))
    .mockResolvedValueOnce(view("away", null)).mockResolvedValueOnce(tail)
    .mockRejectedValueOnce(Error("offline")).mockResolvedValueOnce(expanded("failed"));
  const event = (kind: string, text?: string) => events.get("chat-event")!({
    kind, text, chat_id: "ask", message_id: "old",
  });
  await chat.open("ask");
  component = mount(Ask, { target });
  event("activity", "first tool");
  event("delta", "old text");
  await tick();
  expect(target.textContent).toContain("old text");
  await chat.open("away");
  event("finished");
  await chat.open("ask");
  await tick();
  expect(chat.live.old).toBeUndefined();
  expect(chat.activity.old).toBeUndefined();
  edit("unsent");
  const expand = () => full
    ? chat.older(target.querySelector<HTMLElement>(".scroll")!, true)
    : button("Load older messages").click();
  await expand();
  await settle();
  expect(chat.error).toContain("offline");
  expect(target.textContent).toContain("ask tail");
  expect(button("Load older messages").disabled).toBe(false);
  expect(field().value).toBe("unsent");
  await expand();
  await settle();
  const size = full ? undefined : PAGE * 2;
  expect(get.mock.calls.slice(-2)).toEqual([["ask", size], ["ask", size]]);
  const retry = deferred<void>();
  const start = vi.spyOn(api, "replyRetry").mockReturnValue(retry.promise);
  button("Retry").click();
  expect(start).toHaveBeenCalledExactlyOnceWith("old");
  get.mockResolvedValueOnce(expanded("running"));
  event("changed");
  event("activity", "second tool");
  await settle();
  expect(target.textContent).toContain("second tool");
  event("delta", "new text");
  retry.resolve();
  await settle();
  expect(target.textContent).toContain("new text");
  expect(target.textContent).not.toContain("old text");
  expect(chat.activity.old).toBe("second tool");
  expect(field().value).toBe("unsent");
});

// The Rust side saves a reply before it sends "finished". That event drops the live text at once, so what the
// reader did in the reply only stays if a snapshot with the saved reply was read first.
describe.each(["ask", "group"] as const)("the end of a reply in %s", kind => {
  const LIVE = "Keep this selected\n\n```js\nconst wide = 1;\n```\n\nLast wor";
  const FINAL = LIVE + "ds.";
  const project = kind === "group" ? "A" : null;
  const reply = (id: string, done: boolean): Message => ({ ...view("C", project).messages[0], id, speaker: "seat", seat_id: "seat",
    label: "Claude", exchange: 2, status: done ? "done" : "running", text: done ? FINAL : "" });
  const snapshot = (done: boolean): ChatView => {
    const v = view("C", project);
    return { ...v, revision: "r" + done, has_older: false, messages: [...v.messages, reply("a", done), reply("b", false)] };
  };
  const send = (kind: string, message_id: string, text?: string) => events.get("chat-event")!({ kind, chat_id: "C", message_id, text });
  const md = (id: string) => target.querySelector(`[data-item="${id}"] .md`);

  async function reading() {
    const get = vi.spyOn(api, "chatGet").mockResolvedValue(snapshot(false));
    await chat.open("C", project);
    component = mount(Ask, { target });
    document.body.append(target);
    send("delta", "a", LIVE);
    send("delta", "b", "Other seat\n\nstill wri");
    await settle();
    edit("my draft");
    const pre = md("a")!.querySelector("pre")!, copy = md("a")!.querySelector<HTMLElement>("button.codecopy")!;
    pre.scrollLeft = 120;
    copy.focus();
    document.getSelection()!.selectAllChildren(md("a")!.querySelector("p")!);
    return { get, pre, copy, other: md("b")!.firstChild };
  }
  function finished(other: ChildNode | null) {
    expect(md("a")!.textContent).toContain("Last words.");
    expect(target.textContent!.split("Keep this selected")).toHaveLength(2);
    expect(chat.live.a).toBeUndefined();
    expect(field().value).toBe("my draft");
    // The other seat goes on in the same elements.
    send("delta", "b", "ting");
    flushSync();
    expect(md("b")!.textContent).toContain("still writing");
    expect(md("b")!.firstChild).toBe(other);
  }
  afterEach(() => target.remove());

  it("starts new elements when the snapshot comes after the finished event", async () => {
    const { get, pre, copy, other } = await reading();
    const saved = deferred<ChatView>();
    get.mockReturnValue(saved.promise);
    send("finished", "a");
    await settle();
    expect(get).toHaveBeenCalledTimes(2);
    expect(md("a")).toBeNull();
    expect(target.querySelector('[data-item="a"]')!.textContent).toContain("Thinking…");
    expect(pre.isConnected).toBe(false);
    expect(document.activeElement).not.toBe(copy);
    await vi.advanceTimersByTimeAsync(5000);
    expect(md("a")).toBeNull();
    expect(md("b")!.firstChild).toBe(other);
    saved.resolve(snapshot(true));
    await settle();
    finished(other);
    expect(md("a")!.querySelector("pre")).not.toBe(pre);
    expect(md("a")!.querySelector("pre")!.scrollLeft).toBe(0);
    expect(md("a")!.querySelectorAll("button.codecopy")).toHaveLength(1);
    expect(document.getSelection()!.toString()).not.toContain("Keep this selected");
  });

  it("keeps the elements when a snapshot brings the saved reply before the finished event", async () => {
    const { get, pre, copy, other } = await reading();
    get.mockResolvedValue(snapshot(true));
    const stays = () => {
      expect(md("a")!.querySelector("pre")).toBe(pre);
      expect(pre.scrollLeft).toBe(120);
      expect(document.activeElement).toBe(copy);
      expect(document.getSelection()!.toString()).toBe("Keep this selected");
    };
    send("changed", "");
    await settle();
    stays();
    // The late event reads once more, slowly, and changes nothing on the page.
    const again = deferred<ChatView>();
    get.mockReturnValue(again.promise);
    send("finished", "a");
    await settle();
    stays();
    again.resolve(snapshot(true));
    await settle();
    stays();
    expect(get).toHaveBeenCalledTimes(3);
    finished(other);
  });
});
