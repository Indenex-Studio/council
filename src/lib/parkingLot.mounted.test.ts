// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import ParkingLot from "../views/ParkingLot.svelte";
import { api, type Chat, type ChatView, type Item, type Parked, type Project, type ProjectChat, type Thread, type ThreadView } from "./api.svelte";
import { app } from "./state.svelte";
import { projects } from "./projects.svelte";
import { fire } from "./devmock";
import { chat } from "./chat.svelte";

const project = (id: string) => ({ id, name: id, coordinator_account_id: "demo" }) as Project;
const route = (id: string) => ({ kind: "project", id, section: "parking" } as const);
const worker = { id: "w", kind: "worker", project_id: "A", title: "Notes", number: 7 } as Thread;
const seat = { id: "c", kind: "coordinator", project_id: "A" } as Thread;
const card = (id: string, fields: Partial<Parked> = {}): Parked => ({
  id, title: id, detail: "", category: "mine", status: "parked", project_id: "A",
  source_kind: null, source_id: null, source_item: null, by_label: "You",
  created_at: 1, updated_at: 1, ...fields,
});
const linked = card("From worker", { source_kind: "thread", source_id: worker.id, source_item: "source" });
const item = (thread_id: string, text: string) =>
  ({ id: "source", kind: "user", label: "You", thread_id, text, created_at: 1 }) as Item;
const history = { thread: worker, items: [item(worker.id, "Original request")], has_older: false } as ThreadView;

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

const target = document.createElement("main");
HTMLElement.prototype.scrollIntoView = vi.fn();
HTMLElement.prototype.scrollTo = vi.fn();
let view: ReturnType<typeof mount>;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
const button = (name: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim().startsWith(name))!;
const titles = () => [...target.querySelectorAll("article.pcard button.title")].map(b => b.textContent.trim());
const conversations = () => target.querySelectorAll<HTMLButtonElement>("button.conv");
function fill(label: string, text: string) {
  const field = target.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
  field.value = text;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
}

let rows: Parked[];
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(Element.prototype, "clientWidth", "get").mockReturnValue(1500);
  rows = [linked];
  projects.list = [project("A")];
  projects.threads = { A: [worker] };
  app.view = route("A");
  vi.spyOn(api, "parkedList").mockImplementation(async () => rows);
  vi.spyOn(api, "threadsList").mockImplementation(async id => id === "A" ? [worker, seat] : []);
  vi.spyOn(api, "projectGroupChats").mockResolvedValue([]);
  vi.spyOn(api, "threadGet").mockResolvedValue(history);
  vi.spyOn(api, "projectChat").mockResolvedValue({
    coordinator: seat, reviewer: null, items: [item(seat.id, "Second request")], has_older: false,
  } as ProjectChat);
  vi.spyOn(api, "parkedUpdate").mockImplementation(async (id, title, detail, status) => {
    const update = { ...rows.find(c => c.id === id)!, title, detail, status };
    rows = rows.map(c => c.id === id ? update : c);
    return update;
  });
  document.body.append(target);
});

async function open() {
  view = mount(ParkingLot, { target, props: { get project() { return projects.list[0]; } } });
  await settle();
}

afterEach(async () => {
  if (view) await unmount(view);
  target.remove();
  projects.list = [];
  projects.threads = {};
  app.view = { kind: "ask" };
  app.focusItem = null;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("keeps categories separate from status and recovers old cards in All", async () => {
  rows = [card("Manual"), card("Promise", { category: "missed", status: "next" }),
    card("Older", { category: "legacy" }), card("Unclassified", { category: undefined }),
    card("Elsewhere", { project_id: "B" }), card("Hidden", { category: "legacy", status: "dropped" })];
  await open();
  expect(titles()).toEqual(["Manual"]);
  expect(conversations()).toHaveLength(0);
  button("Possibly missed").click();
  flushSync();
  expect(titles()).toEqual(["Promise"]);
  button("All").click();
  flushSync();
  expect(titles().sort()).toEqual(["Manual", "Older", "Promise", "Unclassified"]);
  button("Dropped").click();
  flushSync();
  button("Restore").click();
  await settle();
  expect(api.parkedUpdate).toHaveBeenCalledWith("Hidden", "Hidden", "", "parked");
  expect(titles()).toContain("Hidden");
  expect(target.textContent).not.toContain("Elsewhere");
});

it("adds, edits and moves a manual card without reading a conversation", async () => {
  rows = [];
  vi.spyOn(api, "parkedAdd").mockImplementation(async (project_id, title, detail) => {
    const added = card("created", { project_id, title, detail });
    rows = [added];
    return added;
  });
  await open();
  fill("Idea", "New idea");
  target.querySelector("form")!.requestSubmit();
  await settle();
  expect(titles()).toEqual(["New idea"]);
  button("New idea").click();
  flushSync();
  fill("Title", "Edited idea");
  button("Save").click();
  await settle();
  target.querySelector<HTMLButtonElement>('[aria-label="Move right"]')!.click();
  await settle();
  expect(api.parkedUpdate).toHaveBeenLastCalledWith("created", "Edited idea", "", "next");
  expect(api.threadGet).not.toHaveBeenCalled();
});

it("opens read-only context in place, restores focus on Escape and navigates only on a source jump", async () => {
  const send = vi.spyOn(api, "projectChatSend").mockResolvedValue();
  const openThread = vi.spyOn(projects, "openThread").mockResolvedValue();
  const openChat = vi.spyOn(chat, "open").mockResolvedValue();
  await open();
  const trigger = conversations()[0];
  trigger.focus();
  trigger.click();
  await settle();
  expect(target.querySelector(".reader .msg.anchor")?.textContent).toContain("Original request");
  expect(app.view).toEqual(route("A"));
  expect(openThread).not.toHaveBeenCalled();
  expect(openChat).not.toHaveBeenCalled();
  expect(send).not.toHaveBeenCalled();
  expect(api.parkedUpdate).not.toHaveBeenCalled();
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  await settle();
  expect(target.querySelector(".reader")).toBeNull();
  expect(document.activeElement).toBe(trigger);
  target.querySelector<HTMLButtonElement>("article.pcard button.link")!.click();
  await settle();
  expect(app.view).toEqual({ kind: "thread", projectId: "A", id: worker.id });
});

it("ignores the previous card's delayed history after selecting another card", async () => {
  rows.push(card("From coordinator", { source_kind: "thread", source_id: seat.id, source_item: "source" }));
  const first = deferred<ThreadView>();
  vi.mocked(api.threadGet).mockReturnValue(first.promise);
  await open();
  conversations()[0].click();
  await settle();
  expect(api.threadGet).toHaveBeenCalled();
  conversations()[1].click();
  await settle();
  expect(target.querySelector(".msg.anchor")?.textContent).toContain("Second request");
  first.resolve(history);
  await settle();
  expect(target.textContent).not.toContain("Original request");
  expect(target.querySelector(".msg.anchor")?.textContent).toContain("Second request");
});

it("discards late board and history reads on a project switch", async () => {
  const pending = deferred<ThreadView>();
  const refresh = deferred<Parked[]>();
  vi.mocked(api.threadGet).mockReturnValue(pending.promise);
  await open();
  conversations()[0].click();
  await settle();
  expect(api.threadGet).toHaveBeenCalled();
  vi.mocked(api.parkedList).mockReturnValueOnce(refresh.promise);
  projects.parkedTick++;
  await settle();
  rows = [card("B only", { project_id: "B" })];
  projects.list = [project("B")];
  app.view = route("B");
  await settle();
  expect(titles()).toEqual(["B only"]);
  refresh.resolve([linked]);
  pending.resolve(history);
  await settle();
  expect(titles()).toEqual(["B only"]);
  expect(target.querySelector(".reader")).toBeNull();
  expect(target.textContent).not.toContain("Original request");
});

it("checks late replies against a fresh snapshot, including a reply during the initial read", async () => {
  const waiting = deferred<ThreadView>();
  const reply = { ...item("w", "Verified reply"), kind: "assistant" as const, id: "later" };
  vi.mocked(api.threadGet).mockReturnValueOnce(waiting.promise).mockResolvedValue({ ...history, items: [...history.items, reply] });
  await open();
  conversations()[0].click();
  await settle();
  fire("thread-event", { thread_id: "w", kind: "item", item: { ...reply, text: "Unverified text" } });
  waiting.resolve(history);
  await settle();
  expect(target.querySelector(".reader")?.textContent).toContain("Verified reply");
  expect(target.textContent).not.toContain("Unverified text");
});

it("never displays a nearby row in place of a missing original and retries an unavailable read", async () => {
  vi.mocked(api.threadGet).mockRejectedValueOnce(new Error("private server response"))
    .mockResolvedValue({ ...history, items: [{ ...item("w", "Unrelated row"), id: "wrong" }] });
  await open();
  conversations()[0].click();
  await settle();
  expect(target.textContent).toContain("Conversation unavailable");
  expect(target.textContent).not.toContain("private server response");
  button("Try again").click();
  await settle();
  expect(target.textContent).toContain("Original message unavailable");
  expect(target.textContent).not.toContain("Unrelated row");
  expect(target.querySelector(".reader .anchor")).toBeNull();
  expect(button("Open thread")).toBeTruthy();
});

it("does not block worker history on a slow group list and hides a relinked group immediately", async () => {
  const group = { id: "g", kind: "group", title: "Team", project_id: "A", association_generation: 1 } as Chat;
  rows.push(card("Saved group message", { source_kind: "chat", source_id: "g", source_item: "m" }));
  const list = deferred<Chat[]>();
  vi.mocked(api.projectGroupChats).mockReturnValueOnce(list.promise);
  vi.spyOn(api, "chatInfo").mockResolvedValue(group);
  vi.spyOn(api, "chatGet").mockResolvedValue({
    chat: group, messages: [{ id: "m", chat_id: "g", label: "You", text: "Group message", created_at: 100 }],
    has_older: false,
  } as ChatView);
  await open();
  conversations()[0].click();
  await settle();
  expect(target.querySelector(".anchor")?.textContent).toContain("Original request");
  list.resolve([group]);
  await settle();
  conversations()[1].click();
  await settle();
  expect(target.querySelector(".anchor")?.textContent).toContain("Group message");
  fire("chat-relinked", { chat_id: "g", previous_project_id: "A", project_id: "B", association_generation: 2 });
  await settle();
  expect(target.querySelector(".reader")).toBeNull();
  expect(conversations()).toHaveLength(1);
  expect(target.textContent).not.toContain("Group message");
});

it("does not jump when an earlier source check completes after a project switch", async () => {
  const pending = deferred<ThreadView>();
  vi.mocked(api.threadGet).mockReturnValue(pending.promise);
  await open();
  target.querySelector<HTMLButtonElement>("article.pcard button.link")!.click();
  await settle();
  app.view = route("B");
  projects.list = [project("B")];
  await settle();
  pending.resolve(history);
  await settle();
  expect(app.view).toEqual(route("B"));
  expect(app.focusItem).toBeNull();
});

it("paginates around the selected message without losing the original", async () => {
  const prior = Array.from({ length: 6 }, (_, n) => ({ ...item("w", "Before " + n), id: "b" + n }));
  const later = Array.from({ length: 7 }, (_, n) => ({ ...item("w", "After " + n), id: "a" + n }));
  vi.mocked(api.threadGet).mockResolvedValue({ ...history, items: [...prior, ...history.items, ...later] });
  await open();
  conversations()[0].click();
  await settle();
  expect(target.querySelectorAll(".msg")).toHaveLength(6);
  button("Earlier messages").click();
  await settle();
  expect(target.textContent).toContain("Before 0");
  button("Later messages").click();
  await settle();
  expect(target.textContent).toContain("After 6");
  expect(target.querySelectorAll(".anchor")).toHaveLength(1);
  expect(target.querySelector(".anchor .words")?.textContent).toBe("Original request");
});
