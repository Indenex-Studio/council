// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import { api, type ChatView, type Project, type ProjectChat } from "./api.svelte";
import { chat, groupDraft } from "./chat.svelte";
import { forgetHistory, historyCache } from "./historyCache";
import { dictation, installShortcut } from "./voice.svelte";
import { draftFor } from "./timeline.svelte";
import { mockInvoke } from "./devmock";
import Ask from "../views/Ask.svelte";
import ProjectChatView from "../views/ProjectChat.svelte";

const events = vi.hoisted(() => new Map<string, (e: unknown) => void>());
vi.mock("./api.svelte", async importOriginal => ({
  ...await importOriginal<typeof import("./api.svelte")>(),
  onEvent: async (name: string, cb: (e: unknown) => void) => {
    events.set(name, cb);
    return () => events.delete(name);
  },
}));

function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

const target = document.createElement("main");
HTMLElement.prototype.scrollTo = vi.fn();
afterEach(() => {
  forgetHistory(null);
  vi.restoreAllMocks();
});

it.each(["button", "shortcut"])("routes deferred Ask dictation to its original draft and ignores deletion (%s)", async mode => {
  vi.spyOn(api, "chatGet").mockImplementation(async id => ({
    chat: { id, kind: "ask", project_id: null, title: id }, messages: [], seats: [],
  } as unknown as ChatView));
  const start = vi.spyOn(dictation, "start").mockResolvedValue(undefined);
  if (mode === "shortcut") installShortcut();
  await chat.open("A");
  document.body.append(target);
  const component = mount(Ask, { target });
  const record = () => {
    if (mode === "button") target.querySelector<HTMLButtonElement>(".mic")!.click();
    else {
      target.querySelector("textarea")!.focus();
      window.dispatchEvent(new KeyboardEvent("keydown", { code: "Space", ctrlKey: true, shiftKey: true }));
    }
    return start.mock.calls.at(-1)![1];
  };
  try {
    await tick();
    const a = draftFor("ask:A");
    const b = draftFor("ask:B");
    a.text = "original";
    b.text = "private B";
    const finish = record();
    await chat.open("B");
    await tick();
    a.text = "edited";
    finish("spoken A");
    await tick();
    expect(target.querySelector("textarea")!.value).toBe("private B");
    expect(a.text).toBe("edited spoken A");
    const deleted = record();
    await chat.open("A");
    await tick();
    forgetHistory({ kind: "chat", id: "B" });
    const replacement = draftFor("ask:B");
    deleted("deleted recording");
    expect(replacement.text).toBe("");
    expect(b.text).toBe("private B");
    expect(target.querySelector("textarea")!.value).toBe("edited spoken A");
    expect(start).toHaveBeenCalledTimes(2);
  } finally {
    await unmount(component);
    target.remove();
  }
});

it("rejects a round after A-B-A before any relink notification reaches the client", async () => {
  const id = await mockInvoke<string>("project_group_start", { projectId: "A" });
  const read = () => mockInvoke<ChatView>("chat_get", { id });
  vi.spyOn(api, "chatGet").mockImplementation(read);
  await chat.open(id, "A");
  const stored = deferred<void>();
  const release = deferred<void>();
  vi.spyOn(api, "groupPost").mockImplementation(async (chatId, text, expectedProject, expectedGeneration) => {
    await mockInvoke("group_post", { chatId, text, expectedProject, expectedGeneration });
    stored.resolve();
    await release.promise;
  });
  const run = vi.spyOn(api, "groupRun").mockImplementation((chatId, rounds, only, expectedProject, expectedGeneration) =>
    mockInvoke("group_run", { chatId, rounds, only, expectedProject, expectedGeneration }));
  const draft = groupDraft(id, "A");
  draft.text = "original post";
  const sending = chat.postGroup(id, null, false);
  await stored.promise;
  draft.text = "new draft";
  await mockInvoke("chat_set_project", { chatId: id, expectedProject: "A", projectId: "B" });
  await mockInvoke("chat_set_project", { chatId: id, expectedProject: "B", projectId: "A" });
  expect(chat.view?.chat.association_generation).toBe(1);
  release.resolve();
  await sending;
  expect(run).toHaveBeenCalledExactlyOnceWith(id, 1, null, "A", 1);
  expect(draft.postError).toContain("changed projects");
  expect(draft.text).toBe("new draft");
  const current = await read();
  expect(current.chat.association_generation).toBe(3);
  expect(current.running_group).toBe(false);
  expect(current.messages.filter(m => m.text === "original post")).toHaveLength(1);
  await expect(mockInvoke("group_post", { chatId: id, text: "stale", expectedProject: "A", expectedGeneration: 1 })).rejects.toThrow("changed projects");
});

it("keeps cached group actions unavailable until verification and passes the verified association", async () => {
  const view = {
    chat: { id: "G", association_generation: 2, project_id: "A", kind: "group", title: "Group" },
    messages: [{ id: "m", chat_id: "G", speaker: "seat", status: "done", label: "Seat", text: "answer" }],
    seats: [], revision: "r", running_group: false,
  } as unknown as ChatView;
  historyCache.put("G", view, "A");
  const check = deferred<ChatView>();
  vi.spyOn(api, "chatGet").mockReturnValue(check.promise);
  const save = vi.spyOn(api, "knowledgeSave").mockResolvedValue({} as Awaited<ReturnType<typeof api.knowledgeSave>>);
  const park = vi.spyOn(api, "parkedAdd").mockResolvedValue(null);
  const remove = vi.spyOn(api, "chatDelete").mockResolvedValue(undefined);
  vi.spyOn(window, "confirm").mockReturnValue(true);
  const opening = chat.open("G", "A");
  const component = mount(Ask, { target });
  const button = (label: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === label);
  try {
    await tick();
    expect(target.textContent).toContain("answer");
    expect(button("Delete")?.disabled).toBe(true);
    button("Delete")!.click();
    expect(remove).not.toHaveBeenCalled();
    for (const label of ["Save to Knowledge", "Park", "Round", "Open as artifact"]) expect(button(label)).toBeUndefined();
    check.resolve({ ...view, messages: [], unchanged: true });
    await opening;
    await tick();
    for (const label of ["Save to Knowledge", "Park", "Round", "Delete"]) expect(button(label)?.disabled).toBe(false);
    button("Save to Knowledge")!.click();
    button("Park")!.click();
    expect(save).toHaveBeenCalledWith(expect.objectContaining({ source_kind: "chat", source_id: "G", project_id: "A" }));
    expect(park).toHaveBeenCalledWith("A", "answer", "answer", { kind: "chat", id: "G", item: "m" }, true);
    button("Delete")!.click();
    expect(remove).toHaveBeenCalledExactlyOnceWith("G", "A");
  } finally {
    await unmount(component);
  }
});

it("renders both active and offscreen seat updates before and after delayed revalidation", async () => {
  const project = { id: "A", coordinator_account_id: "c", reviewer_account_id: "r" } as Project;
  const seat = (id: string, kind: string) => ({ id, kind, project_id: "A", account_id: id, generation: 2, status: "idle", last_activity: null });
  const view = {
    coordinator: seat("c", "coordinator"), reviewer: seat("r", "reviewer"),
    items: [], decisions: [], revision: "r", unchanged: true,
  } as unknown as ProjectChat;
  historyCache.put("A", view, JSON.stringify(["c", "r"]));
  const first = deferred<ProjectChat>();
  const second = deferred<ProjectChat>();
  const get = vi.spyOn(api, "projectChat").mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
  const open = () => mount(ProjectChatView, { target, props: { project } });
  const send = (thread_id: string, data: object) => events.get("thread-event")!({
    thread_id, account_id: thread_id, project_id: "A", generation: 2, ...data,
  });
  const emit = (thread_id: string, text: string) => send(thread_id, { kind: "activity", text });
  const check = async (prefix: string) => {
    await tick();
    expect(target.textContent).toContain("Coordinator: " + prefix + "C");
    expect(target.textContent).toContain("Reviewer: " + prefix + "R");
    expect(target.textContent).not.toContain("foreign");
  };
  let component = open();
  try {
    await tick();
    for (const id of ["c", "r"]) send(id, { kind: "status", status: "working" });
    emit("c", "activeC");
    emit("r", "activeR");
    await check("active");
    await unmount(component);
    for (const id of ["c", "r"]) {
      send(id, { kind: "status", status: "idle" });
      send(id, { kind: "status", status: "working" });
    }
    emit("c", "awayC");
    emit("r", "awayR");
    component = open();
    await check("away");
    emit("r", "latestR");
    emit("c", "latestC");
    for (const id of ["c", "r"]) {
      send(id, { kind: "status", status: "working" });
      send(id, { generation: 1, kind: "status", status: "idle" });
      send(id, { generation: 1, kind: "activity", text: "foreign" });
    }
    emit("other", "foreign");
    second.resolve(view);
    await second.promise;
    first.resolve(view);
    await first.promise;
    await check("latest");
    for (const id of ["c", "r"]) send(id, { kind: "status", status: "idle" });
    await tick();
    expect(target.textContent).not.toContain("latestC");
    expect(target.textContent).not.toContain("latestR");
    expect(get).toHaveBeenCalledTimes(2);
  } finally {
    await unmount(component);
  }
});
