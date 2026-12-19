// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { api, type ProjectChat, type ThreadView } from "./api.svelte";
import { chat } from "./chat.svelte";
import { anchor, draftFor, PAGE, Timeline } from "./timeline.svelte";

vi.mock("./api.svelte", () => ({
  api: { chatGet: vi.fn(), projectChat: vi.fn(), threadGet: vi.fn() },
  onEvent: async () => () => {},
}));

const project = (id: string) => ({ coordinator: { id }, items: [], has_older: true } as unknown as ProjectChat);

it("a late tail cannot overwrite an expanded history or a new visit", async () => {
  let finish!: (v: ProjectChat) => void;
  const pending = new Promise<ProjectChat>(resolve => finish = resolve);
  const get = vi.mocked(api.projectChat).mockReturnValueOnce(pending).mockResolvedValueOnce(project("new"));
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
  expect(detached.view).toBeNull();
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
