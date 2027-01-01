// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import { api, type Artifact, type Chat, type ChatView, type Project, type ProjectChat, type ThreadView } from "./api.svelte";
import { chat, groupDraft } from "./chat.svelte";
import { forgetHistory, historyCache } from "./historyCache";
import { dictation, installShortcut } from "./voice.svelte";
import { draftFor } from "./timeline.svelte";
import * as devmock from "./devmock";
import { mockInvoke } from "./devmock";
import ArtifactPreview from "./ArtifactPreview.svelte";
import { app } from "./state.svelte";
import Sidebar from "./Sidebar.svelte";
import { projects } from "./projects.svelte";
import ProjectGroup from "../views/ProjectGroup.svelte";
import Thread from "../views/ThreadView.svelte";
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
vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
/** Presses this button of the open question. */
async function agree(name: string) {
  await tick();
  const question = document.querySelector("dialog.ask")!;
  [...question.querySelectorAll("button")].find(b => b.textContent === name)!.click();
  await tick();
}

afterEach(() => {
  app.view = { kind: "ask" };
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
  await mockInvoke("chat_set_project", { chatId: id, expectedProject: "A", expectedGeneration: 1, projectId: "B" });
  await mockInvoke("chat_set_project", { chatId: id, expectedProject: "B", expectedGeneration: 2, projectId: "A" });
  expect(chat.view?.chat.association_generation).toBe(1);
  release.resolve();
  await sending;
  expect(run).toHaveBeenCalledExactlyOnceWith(id, 1, null, "A", 1);
  expect(draft.postError).toContain("changed projects");
  expect(draft.text).toBe("new draft");
  const current = await read();
  expect(current.chat.association_generation).toBe(3);
  expect(current.running_group).toBe(false);
  const stale = { id, chatId: id, expectedProject: "A", expectedGeneration: 1, projectId: "B" };
  for (const cmd of ["group_summarize", "project_group_to_coordinator", "group_stop", "chat_set_project", "chat_delete"]) {
    await expect(mockInvoke(cmd, stale)).rejects.toThrow("changed projects");
  }
  await expect(mockInvoke("knowledge_save", { entry: { source_kind: "chat", source_id: id, project_id: "A" }, expectedGeneration: 1 })).rejects.toThrow();
  await expect(mockInvoke("parked_add", { sourceKind: "chat", sourceId: id, projectId: "A", expectedGeneration: 1 })).rejects.toThrow();
  expect((await read()).chat.association_generation).toBe(3);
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
    expect(save).toHaveBeenCalledWith(expect.objectContaining({ source_kind: "chat", source_id: "G", project_id: "A" }), 2);
    expect(park).toHaveBeenCalledWith("A", "answer", "answer", { kind: "chat", id: "G", item: "m" }, true, 2);
    button("Delete")!.click();
    await agree("Delete");
    expect(remove).toHaveBeenCalledExactlyOnceWith("G", "A", 2);
  } finally {
    await unmount(component);
  }
});

it.each(["linked", "unlinked", "navigated"])("uses the current chat association for an artifact source (%s)", async mode => {
  const artifact = { id: "art", chat_id: "G", project_id: "stale", kind: "md", title: "Note", latest: 1 } as Artifact;
  vi.spyOn(api, "artifactGet").mockResolvedValue({ artifact, versions: [] });
  vi.spyOn(api, "artifactRead").mockResolvedValue("note");
  const info = deferred<Chat>();
  const lookup = vi.spyOn(api, "chatInfo").mockReturnValueOnce(info.promise);
  const source = { id: "G", project_id: mode === "unlinked" ? null : "current", kind: "group", association_generation: 4 } as Chat;
  const get = vi.spyOn(api, "chatGet").mockResolvedValue({ chat: source, seats: [], messages: [] } as unknown as ChatView);
  app.view = { kind: "artifacts" };
  const component = mount(ArtifactPreview, { target, props: { id: "art" } });
  try {
    await vi.waitFor(() => expect(target.textContent).toContain("from chat"));
    action("from chat").click();
    expect(lookup).toHaveBeenCalledExactlyOnceWith("G");
    if (mode === "navigated") app.view = { kind: "settings" };
    info.resolve(source);
    await info.promise;
    await tick();
    if (mode === "navigated") {
      expect(app.view.kind).toBe("settings");
      expect(get).not.toHaveBeenCalled();
    } else if (mode === "linked") {
      expect(app.view).toEqual({ kind: "project", id: "current", section: "group", chat: "G" });
      const group = mount(ProjectGroup, { target, props: { chatId: "G" } });
      try {
        await vi.waitFor(() => expect(chat.contextReady).toBe(true));
        expect(chat.view?.chat.project_id).toBe("current");
      } finally { await unmount(group); }
    } else {
      expect(app.view.kind).toBe("ask");
      await vi.waitFor(() => expect(chat.contextReady).toBe(true));
      expect(chat.view?.chat.project_id).toBeNull();
    }
    expect(get).toHaveBeenCalledTimes(mode === "navigated" ? 0 : 1);
  } finally { await unmount(component); }
});

// The compact sidebar keeps recent and group chats behind dropdowns.
function openSidebarMenu(label: "Recent" | "Group chats") {
  flushSync(); // let the sidebar's mount effects settle before opening
  [...target.querySelectorAll<HTMLButtonElement>(".sidebar button[aria-expanded]")]
    .find(b => b.textContent.includes(label))!.click();
  flushSync();
}

function action(label: string) {
  const button = [...target.querySelectorAll("button")].find(b => b.textContent.trim() === label);
  if (!button) throw new Error("Missing button " + label);
  return button;
}

function enterDraft(text: string) {
  const field = target.querySelector("textarea")!;
  field.value = text;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
}

it("blocks worker mutations through failed verification and retries without losing drafts", async () => {
  const view = {
    thread: { id: "W", project_id: "P", title: "worker", status: "working", backend: "claude" },
    items: [{ thread_id: "W", id: "m", kind: "assistant", text: "visible answer" }],
    decisions: [], revision: "w", running: true,
  } as unknown as ThreadView;
  historyCache.put("W", view, JSON.stringify([null, null, null]));
  const pending = deferred<void>();
  vi.spyOn(api, "threadGet").mockReturnValueOnce(pending.promise.then(() => { throw Error("offline"); })).mockResolvedValue(view);
  const stop = vi.spyOn(api, "threadStop").mockResolvedValue(undefined);
  const done = vi.spyOn(api, "threadMarkDone").mockResolvedValue(undefined);
  const send = vi.spyOn(api, "threadSend").mockResolvedValue(undefined);
  const component = mount(Thread, { target, props: { id: "W" } });
  try {
    await tick();
    expect(target.textContent).toContain("visible answer");
    enterDraft("keep this");
    await tick();
    for (const label of ["Stop", "Interrupt", "Mark done", "Switch account or model", "Remove", "Park", "Send"]) {
      expect(action(label).disabled).toBe(true);
      action(label).click();
    }
    pending.resolve();
    await vi.waitFor(() => expect(target.textContent).toContain("offline"));
    expect(target.textContent).toContain("visible answer");
    expect(target.querySelector("textarea")!.value).toBe("keep this");
    expect(action("Mark done").disabled).toBe(true);
    expect(stop).not.toHaveBeenCalled();
    expect(done).not.toHaveBeenCalled();
    expect(send).not.toHaveBeenCalled();
    action("Retry").click();
    await vi.waitFor(() => expect(action("Send").disabled).toBe(false));
    action("Send").click();
    expect(send).toHaveBeenCalledExactlyOnceWith("W", "keep this", [], undefined, expect.any(String));
  } finally { await unmount(component); }
});

it("gates reply choices, menu actions and seat changes, but not the composer, while project history is cached", async () => {
  const project = { id: "P", coordinator_account_id: "c", reviewer_account_id: "r" } as Project;
  const view = {
    coordinator: { id: "c", account_id: "c", generation: 1, project_id: "P", status: "working" }, coordinator_running: true,
    items: [{ thread_id: "c", id: "m", kind: "assistant", text: "Choose?\n- First\n- Second" }],
    decisions: [], revision: "p",
  } as unknown as ProjectChat;
  historyCache.put("P", view, JSON.stringify(["c", "r"]));
  const pending = deferred<ProjectChat>();
  vi.spyOn(api, "projectChat").mockReturnValueOnce(pending.promise).mockResolvedValue(view);
  const send = vi.spyOn(api, "projectChatSend").mockResolvedValue(undefined);
  const component = mount(ProjectChatView, { target, props: { project } });
  try {
    await tick();
    enterDraft("draft");
    target.querySelector<HTMLButtonElement>(".more")!.click();
    await tick();
    for (const label of ["First", "Set up with the coordinator", "Stop", "Group chat", "Save to Knowledge", "Park"]) {
      expect(action(label).disabled).toBe(true);
      action(label).click();
    }
    expect(target.querySelector("select")!.disabled).toBe(true);
    expect(send).toHaveBeenCalledExactlyOnceWith("P", "draft", [], ["c", "r", false], expect.any(String), undefined);
    send.mockClear();
    pending.resolve({ ...view, unchanged: true, items: [] });
    await vi.waitFor(() => expect(action("First").disabled).toBe(false));
    action("First").click();
    expect(send).toHaveBeenCalledExactlyOnceWith("P", "First");
    expect(target.querySelector("textarea")!.value).toBe("");
  } finally { await unmount(component); }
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

it("never exposes a cold stale WebFetch grant and delegates live validation to the worker", async () => {
  const request = { id: "web", thread_id: "W", kind: "approval", status: "open", label: "WebFetch",
    text: "fetch", data: { input: { url: "https://www.example.org/help" } } };
  const view = {
    thread: { id: "W", project_id: "P", status: "waiting_for_you", backend: "claude", generation: 7 },
    items: [request], decisions: [], running: true,
  } as unknown as ThreadView;
  const first = deferred<ThreadView>(), second = deferred<ThreadView>();
  let reads = 0;
  vi.spyOn(api, "threadGet").mockImplementation(async (_, limit) => limit === 0 ? view : ++reads === 1 ? first.promise : second.promise);
  const persist = vi.spyOn(api, "settingsSet").mockImplementation(async settings => settings);
  const allow = vi.spyOn(api, "threadAllowSite").mockResolvedValue(undefined);
  const component = mount(Thread, { target, props: { id: "W" } });
  try {
    await tick();
    events.get("thread-event")!({ thread_id: "W", generation: 7, kind: "item_updated", item: { ...request, status: "expired" } });
    first.resolve(view);
    await vi.waitFor(() => expect(reads).toBe(2));
    expect(target.textContent).not.toContain("Always allow");
    expect(allow).not.toHaveBeenCalled();
    second.resolve({ ...view, items: [{ ...view.items[0], id: "new" }] });
    await vi.waitFor(() => expect(target.textContent).toContain("Always allow example.org"));
    action("Always allow example.org").click();
    expect(allow).toHaveBeenCalledExactlyOnceWith("W", "new", 7, "example.org");
    expect(persist).not.toHaveBeenCalled();
  } finally { await unmount(component); }
});

it.each(["new2", null])("preserves verified Stop across coordinator switch and reviewer selection %s", async reviewer => {
  const project = { id: "P", coordinator_account_id: "new", reviewer_account_id: reviewer } as Project;
  const seat = (id: string) => ({ id, account_id: "old-" + id, project_id: "P", generation: 3, status: "working", last_activity: "old activity" });
  const view = {
    coordinator: seat("c"), reviewer: seat("r"), coordinator_running: true, reviewer_running: true,
    items: [{ thread_id: "c", id: "m", kind: "assistant", text: "Choose?\n- First\n- Second" }], decisions: [],
  } as unknown as ProjectChat;
  historyCache.put("P", view, JSON.stringify(["new", reviewer]));
  const pending = deferred<ProjectChat>();
  vi.spyOn(api, "projectChat").mockReturnValueOnce(pending.promise).mockResolvedValue({ ...view, coordinator_running: false, reviewer_running: false });
  const stop = vi.spyOn(api, "seatStop").mockResolvedValue(undefined);
  const component = mount(ProjectChatView, { target, props: { project } });
  try {
    await tick();
    expect(target.textContent).toContain("Choose?");
    expect(target.querySelector(".seats button")).toBeNull();
    pending.resolve(view);
    await vi.waitFor(() => expect(target.textContent).toContain("Previous reviewer"));
    expect(target.textContent).not.toContain("old activity");
    expect(target.querySelector(".seats .dot")).toBeNull();
    expect([...target.querySelectorAll("button")].map(b => b.textContent?.trim()).filter(t => ["Interrupt", "First"].includes(t!))).toEqual([]);
    const buttons = target.querySelectorAll<HTMLButtonElement>(".seats button");
    expect(buttons).toHaveLength(2);
    for (const [n, kind] of (["coordinator", "reviewer"] as const).entries()) {
      const seat = view[kind]!;
      expect(buttons[n].parentElement?.textContent).toContain("Previous " + kind + " · " + seat.account_id);
      buttons[n].click();
      expect(stop).toHaveBeenNthCalledWith(n + 1, "P", kind, seat);
      events.get("thread-event")!({ thread_id: seat.id, account_id: seat.account_id, generation: 3, project_id: "P", kind: "status", status: "stopped" });
    }
    await tick();
    expect(target.querySelector(".seats button")).toBeNull();
  } finally { await unmount(component); }
});

it.each([false, true])("removes a deleted project group from the mounted sidebar without hijacking navigation (switched %s)", async switched => {
  const projectId = "active";
  const id = await mockInvoke<string>("project_group_start", { projectId });
  projects.list = [{ id: projectId, name: "Active" } as Project];
  await projects.loadGroupChats(projectId);
  app.view = { kind: "project", id: projectId, section: "group", chat: id };
  const sidebar = mount(Sidebar, { target });
  const group = mount(ProjectGroup, { target, props: { chatId: id } });
  try {
    await vi.waitFor(() => expect(action("Delete").disabled).toBe(false));
    openSidebarMenu("Group chats");
    expect(target.querySelector('button[title="Hearthwood: Plan the bridge level"]')).toBeTruthy();
    action("Delete").click();
    await agree("Delete");
    if (switched) app.view = { kind: "artifacts" };
    await vi.waitFor(() => expect(projects.groupChats[projectId]).toEqual([]));
    // Navigation closes the dropdown; reopen it so the check sees the live list.
    if (!switched) openSidebarMenu("Group chats");
    expect(target.querySelector('button[title="Hearthwood: Plan the bridge level"]')).toBeNull();
    expect(app.view).toEqual(switched ? { kind: "artifacts" } : { kind: "project", id: projectId, section: "chat" });
    expect(chat.view).toBeNull();
  } finally {
    await unmount(group);
    await unmount(sidebar);
    projects.list = [];
    projects.groupChats = {};
  }
});

it("invalidates deleted project and group history even when folder cleanup failed", async () => {
  const projectId = "cleanup";
  const id = await mockInvoke<string>("project_group_start", { projectId });
  await chat.open(id, projectId);
  historyCache.put(projectId, { coordinator: null, reviewer: null, items: [] } as unknown as ProjectChat);
  expect(chat.view?.chat.id).toBe(id);
  expect(historyCache.get("chat", id, projectId)).toBeDefined();
  const worker = draftFor("ThreadView:deleted");
  worker.text = "private";
  const delayed = worker.capture((_, value) => value);
  const original = devmock.mockInvoke;
  vi.spyOn(devmock, "mockInvoke").mockImplementation(async (cmd, args) => {
    const result = await original(cmd, args);
    return cmd === "project_delete" ? { ...result as object, threads: ["deleted"], cleanup_warning: "Project deleted. Folder remains." } : result;
  });
  expect(await api.projectDelete(projectId)).toContain("Folder remains");
  delayed("late");
  expect(worker.text).toBe("private");
  expect(draftFor("ThreadView:deleted").text).toBe("");
  expect(chat.view).toBeNull();
  expect(historyCache.get("project", projectId)).toBeUndefined();
  expect(historyCache.get("chat", id, projectId)).toBeUndefined();
});

it.each(["ipc", "git", "unknown"])("retries failed Git metadata (%s) before enabling Remove", async failure => {
  const view = { thread: { id: "W", project_id: "P", status: "stopped", backend: "claude", branch: "feature", worktree_path: "fixture" },
    items: [], decisions: [], running: false, dirty: null, delivery: null, git_error: null } as unknown as ThreadView;
  const git = deferred<ThreadView>();
  let lookups = 0;
  vi.spyOn(api, "threadGet").mockImplementation(async (_, limit) => {
    if (limit !== 0) return view;
    if (++lookups === 1) {
      if (failure === "ipc") throw Error("Git unavailable");
      return { ...view, git_error: failure === "git" ? "Git unavailable" : null };
    }
    return git.promise;
  });
  const component = mount(Thread, { target, props: { id: "W" } });
  try {
    await vi.waitFor(() => expect(target.textContent).toMatch(/Git (metadata )?unavailable/));
    expect(action("Remove").disabled).toBe(true);
    action("Retry").click();
    await vi.waitFor(() => expect(lookups).toBe(2));
    expect(action("Remove").disabled).toBe(true);
    git.resolve({ ...view, dirty: false, delivery: { uncommitted: false, unpushed: 0, pushed: false, commits: 0 } });
    await vi.waitFor(() => expect(action("Remove").disabled).toBe(false));
    expect(target.textContent).not.toContain("Git unavailable");
  } finally { await unmount(component); }
});

it("New chat leaves a project group for an empty Ask composer without losing its draft", async () => {
  const projectId = "new-chat";
  const id = await mockInvoke<string>("project_group_start", { projectId });
  app.view = { kind: "project", id: projectId, section: "group", chat: id };
  const component = mount(ProjectGroup, { target, props: { chatId: id } });
  try {
    await vi.waitFor(() => expect(action("New chat")).toBeTruthy());
    groupDraft(id, projectId).text = "save for later";
    action("New chat").click();
    await tick();
    expect(app.view).toEqual({ kind: "ask" });
    expect(chat.view).toBeNull();
    expect(groupDraft(id, projectId).text).toBe("save for later");
  } finally { await unmount(component); }
  const ask = mount(Ask, { target });
  try {
    await tick();
    expect(target.querySelector("textarea")?.value).toBe("");
    expect(target.textContent).not.toContain("Loading…");
  } finally { await unmount(ask); }
});

it.each(["away", "edited", "same text", "rejected"])("settles a delayed Ask send against its original draft (%s)", async mode => {
  const accounts = app.accounts;
  app.accounts = [{ id: "seat", kind: "claude", name: "Test" } as typeof accounts[number]];
  vi.spyOn(api, "chatGet").mockImplementation(async id => ({
    chat: { id, kind: "ask", project_id: null }, seats: [], messages: [],
  } as unknown as ChatView));
  const accepted = deferred<void>();
  const send = vi.spyOn(api, "askSend").mockImplementation(async () => {
    await accepted.promise;
    if (mode === "rejected") throw Error("declined");
    return { chat_id: "A" };
  });
  await chat.open("A");
  const component = mount(Ask, { target });
  try {
    const a = draftFor("ask:A"), b = draftFor("ask:B");
    a.text = "submitted";
    b.text = "destination";
    await tick();
    action("Send").click();
    expect(send).toHaveBeenCalledExactlyOnceWith("A", "submitted", ["seat"], [], expect.any(String));
    await chat.open("B");
    await tick();
    expect(action("Send").disabled).toBe(false);
    if (mode === "edited" || mode === "same text") {
      await chat.open("A");
      await tick();
      expect(action("Send").disabled).toBe(true);
      a.text = "newer";
      if (mode === "same text") a.text = "submitted";
      await chat.open("B");
    }
    accepted.resolve();
    await vi.waitFor(() => expect(a.posting).toBe(false));
    expect(chat.view?.chat.id).toBe("B");
    expect(chat.error).toBeNull();
    expect(b.text).toBe("destination");
    await chat.open("A");
    await tick();
    expect(target.querySelector("textarea")?.value).toBe(mode === "away" ? "" : mode === "edited" ? "newer" : "submitted");
  } finally {
    await unmount(component);
    app.accounts = accounts;
  }
});

it.each(["threadStop", "threadInterrupt"] as const)("limits %s to workers and keeps dedicated seat controls available", async command => {
  const view = await api.projectChat("p1", 40);
  for (const kind of ["coordinator", "reviewer"] as const) {
    const seat = view[kind]!;
    await expect(api[command](seat.id)).rejects.toThrow("project seat controls");
    const dedicated = command === "threadStop" ? api.seatStop : api.seatInterrupt;
    await expect(dedicated("p1", kind, seat)).resolves.toBeNull();
  }
  await expect(api[command]("t1")).resolves.toBeNull();
});

it.each(["before", "during", "after", "delayed relink"])("keeps a moved group live across A removal and B navigation (%s)", async timing => {
  const id = "moved";
  const route = (project: string) => {
    app.view = { kind: "project", id: project, section: "group", chat: id };
  };
  const view = (project: string) => ({
    chat: { id, title: id, kind: "group", project_id: project, association_generation: project === "A" ? 1 : 2 },
    seats: [], messages: project === "A" ? [] : [
      { id: "live", chat_id: id, speaker: "seat", label: "Seat", status: "running", text: "" },
    ],
  } as unknown as ChatView);
  const pending = deferred<ChatView>();
  vi.spyOn(api, "accountLimits").mockResolvedValue([]);
  vi.spyOn(api, "chatsRecent").mockResolvedValue([]);
  const get = vi.spyOn(api, "chatGet").mockResolvedValueOnce(view("A")).mockReturnValueOnce(pending.promise);
  const start = vi.spyOn(dictation, "start").mockResolvedValue(undefined);
  await chat.init();
  const record = () => {
    target.querySelector<HTMLButtonElement>(".mic")!.click();
    return start.mock.calls.at(-1)![1];
  };
  const delta = (text: string, message_id = "live") =>
    events.get("chat-event")!({ kind: "delta", chat_id: id, message_id, text });
  const removeA = () => events.get("history-removed")!({ kind: "project", id: "A" });
  route("A");
  const component = mount(ProjectGroup, { target, props: { chatId: id } });
  try {
    await vi.waitFor(() => expect(chat.contextReady).toBe(true));
    const old = groupDraft(id, "A");
    old.text = "private A";
    const delayed = record();
    const delayedRelink = timing === "delayed relink";
    const relink = () => events.get("chat-relinked")!({ chat_id: id, project_id: "B", association_generation: 2 });
    delta("old", delayedRelink ? "live" : "previous");
    if (delayedRelink) removeA();
    else relink();
    await tick();
    if (!delayedRelink) expect(target.textContent).toContain("moved to another project");
    const current = groupDraft(id, "B");
    current.text = "newer B";
    if (timing === "before") removeA();
    route("B");
    await tick();
    expect(get).toHaveBeenCalledTimes(2);
    delta("prefix");
    if (timing === "during") removeA();
    pending.resolve(view("B"));
    await vi.waitFor(() => expect(chat.contextReady).toBe(true));
    if (delayedRelink) relink();
    const valid = record();
    if (timing === "after") removeA();
    delayed("secret");
    valid("recording");
    delta(" suffix");
    await tick();
    expect(target.textContent).toContain("prefix suffix");
    expect(target.querySelector("textarea")!.value).toBe("newer B recording");
    expect(old.text).toBe("private A");
    expect(groupDraft(id, "A").text).toBe("");
    expect(groupDraft(id, "B")).toBe(current);
    events.get("history-removed")!({ kind: "chat", id });
    delta("late");
    expect(chat.live.live).toBeUndefined();
    expect(groupDraft(id, "B").text).toBe("");
  } finally { await unmount(component); }
});

it.each([81, 82])("pages %i retries in an expanded Ask without stale buttons or text", async count => {
  await chat.init();
  const id = "retry-pages";
  const overlap = count === 82;
  const pageTwo = deferred<void>();
  let firstRunning = overlap ? 1 : 0;
  const rows = Array.from({ length: count }, (_, i) => ({
    id: "reply" + i, chat_id: id, speaker: "seat", label: "Seat", status: "done", text: "prior answer " + i,
    created_at: 1, exchange: i,
  }));
  const view = { chat: { id, kind: "ask", project_id: null }, seats: [], messages: rows } as unknown as ChatView;
  const pages: number[] = [];
  const get = vi.spyOn(api, "chatGet").mockImplementation(async (_, limit, _known, after, _refresh, runningAfter) => {
    if (!after) return limit ? { ...view, messages: view.messages.slice(-limit), has_older: true } : view;
    const start = Math.max(firstRunning, rows.findIndex(row => row.id === runningAfter) + 1);
    const messages = view.messages.slice(start, start + limit!).map(m => ({ ...m, status: "running" as const }));
    pages.push(messages.length);
    if (overlap && pages.length === 2) await pageTwo.promise;
    return { ...view, messages, running_after: start + messages.length < rows.length ? messages.at(-1)!.id : null };
  });
  await chat.open(id);
  const component = mount(Ask, { target });
  const buttons = (label: string) => [...target.querySelectorAll("button")].filter(b => b.textContent === label);
  try {
    await chat.older(undefined, true);
    await tick();
    expect(buttons("Retry")).toHaveLength(count);
    await chat.reload();
    if (overlap) {
      // Row zero restarts behind the cursor while page two is blocked.
      // Replace that pending read before it can process the notification.
      expect(pages).toEqual([40, 40]);
      firstRunning = 0;
      events.get("chat-event")!({ kind: "changed", chat_id: id });
      await chat.reload();
      pageTwo.resolve();
    }
    await vi.waitFor(() => expect(chat.loading).toBe(false));
    await tick();
    expect(buttons("Stop")).toHaveLength(count);
    expect(pages).toEqual(overlap ? [40, 40, 40, 1, 40, 40, 2] : [40, 40, 1]);
    expect(get.mock.calls.filter(call => call[1] === undefined)).toHaveLength(1);
    expect(get.mock.calls.slice(2).every(call => call[1] === 40 && call[3] === rows.at(-1)!.id)).toBe(true);
    expect(buttons("Retry")).toHaveLength(0);
    expect(target.textContent).not.toContain("prior answer");
  } finally { await unmount(component); }
});

it.each([[0, 75, 2], [10, 75, 6], [50, 75, 26], [10, 250, 5]])("publishes sidebar snapshots during 100 notifications spaced %i ms apart with %i ms reads", async (spacing, latency, reads) => {
  vi.useFakeTimers();
  await chat.init();
  const component = mount(Sidebar, { target });
  openSidebarMenu("Recent");
  let version = 0;
  let active = 0;
  let peak = 0;
  const recent = vi.spyOn(api, "chatsRecent").mockImplementation(async () => {
    const title = "Snapshot " + version;
    peak = Math.max(peak, ++active);
    await new Promise(resolve => setTimeout(resolve, latency));
    active--;
    return [{ id: "away", title, kind: "ask" } as Chat];
  });
  try {
    for (version = 1; version <= 100; version++) {
      events.get("chat-event")!({ kind: "changed", chat_id: "away" });
      if (spacing) await vi.advanceTimersByTimeAsync(spacing);
      if (spacing && version === 30) expect(target.textContent).toContain("Snapshot ");
    }
    version = 100;
    await vi.advanceTimersByTimeAsync(300);
    expect(target.textContent).toContain("Snapshot 100");
    expect(recent).toHaveBeenCalledTimes(reads);
    expect(peak).toBe(1);
  } finally {
    await unmount(component);
    vi.useRealTimers();
  }
});

it.each(["missing", "mismatch", "relinked", "offline"])("offers explicit recovery for a %s Ask open without rerouting drafts", async failure => {
  const view = { chat: { id: "original", kind: "ask", project_id: null }, seats: [], messages: [] } as unknown as ChatView;
  const retry = deferred<ChatView>();
  const get = vi.spyOn(api, "chatGet");
  const fail = () => {
    if (failure === "mismatch") get.mockResolvedValueOnce({ ...view, chat: { ...view.chat, project_id: "other" } });
    else if (failure === "relinked") get.mockRejectedValueOnce(Error("The chat changed projects. Reopen it before continuing."));
    else get.mockRejectedValueOnce(Error(failure === "missing" ? "no chat with id original" : "offline"));
  };
  const send = vi.spyOn(api, "askSend").mockRejectedValue(Error("unexpected send"));
  draftFor("ask:original").text = "original private draft";
  draftFor("ask:new").text = "independent draft";
  fail();
  get.mockReturnValueOnce(retry.promise);
  await chat.open("original");
  const component = mount(Ask, { target });
  try {
    await tick();
    expect(target.querySelector("textarea")).toBeNull();
    expect(target.textContent).toContain("Couldn’t open");
    action("Retry").click();
    await tick();
    expect(target.querySelector("textarea")).toBeNull();
    expect(get.mock.calls.map(call => call[0])).toEqual(["original", "original"]);
    retry.resolve(view);
    await vi.waitFor(() => expect(target.querySelector("textarea")?.value).toBe("original private draft"));
    fail();
    await chat.open("original");
    await tick();
    // A transient failure may retain an existing preview. Cold opens never
    // present the unrelated new-chat draft as a follow-up.
    if (failure === "offline") {
      historyCache.drop("chat", "original");
      fail();
      await chat.open("original");
      await tick();
    }
    action("New chat").click();
    await tick();
    expect(target.querySelector("textarea")?.value).toBe("independent draft");
    expect(draftFor("ask:original").text).toBe("original private draft");
    expect(send).not.toHaveBeenCalled();
    expect(chat.verificationFailed).toBe(false);
  } finally { await unmount(component); }
});

it.each([false, true])("moves the mounted sidebar group A to B across a relink burst (pending reads %s)", async pending => {
  vi.useFakeTimers();
  vi.spyOn(api, "accountLimits").mockResolvedValue([]);
  vi.spyOn(api, "chatsRecent").mockResolvedValue([]);
  await chat.init();
  const group = (project_id: string, association_generation: number) =>
    ({ id: "moved", kind: "group", title: "Synthetic group", project_id, association_generation } as Chat);
  const old = group("A", 1), moved = group("B", 2);
  projects.list = ["A", "B", "C"].map(id => ({ id, name: id } as Project));
  projects.groupChats = { A: [old], B: [], C: [] };
  const delayed = deferred<void>();
  const reads: string[] = [];
  const original = devmock.mockInvoke;
  vi.spyOn(devmock, "mockInvoke").mockImplementation(async (cmd, args) => {
    if (cmd !== "project_group_chats") return original(cmd, args);
    const id = String(args?.projectId);
    reads.push(id);
    if (pending && reads.length <= 2) {
      await delayed.promise;
      return id === "A" ? [old] : [];
    }
    return id === "B" ? [moved] : [];
  });
  const show = (id: string) => { app.view = { kind: "project", id, section: "chat" }; };
  show("A");
  const sidebar = mount(Sidebar, { target });
  const button = () => target.querySelector<HTMLButtonElement>('button[title="Synthetic group"]');
  try {
    await tick();
    openSidebarMenu("Group chats");
    expect(button()).toBeTruthy();
    if (pending) {
      void projects.loadGroupChats("A");
      void projects.loadGroupChats("B");
      await vi.advanceTimersByTimeAsync(0);
      expect(reads.sort()).toEqual(["A", "B"]);
    }
    const relink = events.get("chat-relinked")!;
    for (let i = 0; i < 100; ++i) relink({
      chat_id: "moved", previous_project_id: "A", project_id: "B", association_generation: 2,
    });
    // A delayed event for the previous association arrives while both
    // lists are empty, before either guarded read has returned.
    relink({ chat_id: "moved", previous_project_id: "B", project_id: "A", association_generation: 1 });
    delayed.resolve();
    await vi.advanceTimersByTimeAsync(1);
    expect(button()).toBeNull();
    await vi.advanceTimersByTimeAsync(150);
    expect(projects.groupChats.A).toEqual([]);
    expect(projects.groupChats.B).toEqual([moved]);
    show("B");
    await tick();
    openSidebarMenu("Group chats");
    expect(button()).toBeTruthy();
    relink({ chat_id: "moved", previous_project_id: "B", project_id: "A", association_generation: 1 });
    events.get("history-removed")!({ kind: "project", id: "A" });
    await vi.advanceTimersByTimeAsync(500);
    expect(projects.groupChats.A).toBeUndefined();
    expect(button()).toBeTruthy();
    expect(reads.sort()).toEqual(pending ? ["A", "A", "B", "B"] : ["A", "B"]);
    button()!.click();
    expect(app.view).toEqual({ kind: "project", id: "B", section: "group", chat: "moved" });
  } finally {
    await unmount(sidebar);
    projects.list = [];
    projects.groupChats = {};
    vi.useRealTimers();
  }
});

function pasteFixture(mode: "files" | "items" | "both" | "text", text = "") {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  const png = () => new File(["fixture"], "shot.png", { type: "image/png" });
  Object.defineProperty(event, "clipboardData", { value: {
    files: mode === "files" || mode === "both" ? [png()] : [],
    items: mode === "items" || mode === "both" ? [{ kind: "file", type: "image/png", getAsFile: png }] : [],
    getData: (type: string) => type === "text/plain" ? text : "",
  } });
  target.querySelector("textarea")!.dispatchEvent(event);
  return event.defaultPrevented;
}

it.each(["coordinator", "worker", "ask", "group", "project group"])("pastes, removes and sends images in mounted %s", async kind => {
  const accounts = app.accounts;
  app.accounts = [{ id: "a", kind: "claude", name: "Test" } as typeof accounts[number]];
  const project = { id: "P", coordinator_account_id: "a", reviewer_account_id: null } as Project;
  const projectId = kind === "project group" ? "P" : null;
  const history = { id: "original", chat_id: "G", text: "", speaker: "user", kind: "user", label: "You", exchange: 0, images: ["original"], data: { images: ["original"] } };
  vi.spyOn(api, "projectChat").mockResolvedValue({
    coordinator: { id: "C", project_id: "P", account_id: "a", status: "idle" }, items: [{ ...history, thread_id: "C" }], decisions: [],
  } as unknown as ProjectChat);
  vi.spyOn(api, "threadGet").mockResolvedValue({
    thread: { id: "W", project_id: "P", account_id: "a", status: "working", backend: "claude" },
    items: [{ ...history, thread_id: "W" }], decisions: [], running: true,
  } as unknown as ThreadView);
  vi.spyOn(api, "chatGet").mockResolvedValue({
    chat: { id: "G", project_id: projectId, kind: kind === "ask" ? "ask" : "group", association_generation: 3 },
    seats: [], messages: [history], running_group: false,
  } as unknown as ChatView);
  const upload = vi.spyOn(api, "chatImageAdd").mockResolvedValue("shot");
  const ask = vi.spyOn(api, "askSend").mockResolvedValue({ chat_id: "G" });
  const group = vi.spyOn(api, "groupPost").mockResolvedValue(undefined);
  vi.spyOn(api, "groupRun").mockResolvedValue(undefined);
  const worker = vi.spyOn(api, "threadSend").mockResolvedValue(undefined);
  const coordinator = vi.spyOn(api, "projectChatSend").mockResolvedValue(undefined);
  if (projectId) app.view = { kind: "project", id: projectId, section: "group", chat: "G" };
  else if (kind === "ask" || kind === "group") await chat.open("G");
  document.body.append(target);
  const component = kind === "coordinator" ? mount(ProjectChatView, { target, props: { project } })
    : kind === "worker" ? mount(Thread, { target, props: { id: "W" } })
    : projectId ? mount(ProjectGroup, { target, props: { chatId: "G" } }) : mount(Ask, { target });
  const preview = () => target.querySelector('img[alt="To send"]');
  try {
    await vi.waitFor(() => expect(target.querySelector<HTMLButtonElement>(".attach")?.disabled).toBe(false));
    await vi.waitFor(() => expect(target.querySelector('img[alt="Pasted"]')).toBeTruthy());
    const field = target.querySelector("textarea")!;
    field.focus();
    expect(pasteFixture("text", "hello")).toBe(false);
    expect(upload).not.toHaveBeenCalled();
    expect(pasteFixture("both")).toBe(true);
    await vi.waitFor(() => expect(preview()).toBeTruthy());
    expect(upload).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(field);
    target.querySelector<HTMLButtonElement>('[aria-label="Remove image"]')!.click();
    await tick();
    expect(preview()).toBeNull();
    expect(action("Send").disabled).toBe(true);
    const caption = kind === "worker" ? "caption" : "";
    expect(pasteFixture(kind === "worker" ? "items" : "files", caption)).toBe(true);
    await tick();
    expect(action("Send").disabled).toBe(true);
    await vi.waitFor(() => expect(action("Send").disabled).toBe(false));
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true }));
    expect(preview()).toBeTruthy();
    action("Send").click();
    await vi.waitFor(() => expect(preview()).toBeNull());
    if (kind === "coordinator") expect(coordinator).toHaveBeenCalledExactlyOnceWith("P", "", ["shot"], ["a", null, false], expect.any(String), undefined);
    else if (kind === "worker") expect(worker).toHaveBeenCalledExactlyOnceWith("W", "caption", ["shot"], "a", expect.any(String));
    else if (kind === "ask") expect(ask).toHaveBeenCalledExactlyOnceWith("G", "", ["a"], ["shot"], expect.any(String));
    else expect(group).toHaveBeenCalledExactlyOnceWith("G", "", projectId, 3, ["shot"], expect.any(String));
  } finally {
    await unmount(component);
    target.remove();
    app.accounts = accounts;
  }
});

it("keeps async paste private across Ask navigation, failure, retry and cancellation", async () => {
  const accounts = app.accounts;
  app.accounts = [{ id: "seat", kind: "claude", name: "Test" } as typeof accounts[number]];
  vi.spyOn(api, "chatGet").mockImplementation(async id => ({
    chat: { id, kind: "ask", project_id: null }, seats: [], messages: [],
  } as unknown as ChatView));
  const upload = deferred<string>();
  const add = vi.spyOn(api, "chatImageAdd").mockReturnValueOnce(upload.promise);
  const send = vi.spyOn(api, "askSend").mockRejectedValueOnce(Error("offline")).mockResolvedValue({ chat_id: "A" });
  await chat.open("A");
  const component = mount(Ask, { target });
  try {
    await tick();
    pasteFixture("files");
    await vi.waitFor(() => expect(add).toHaveBeenCalledOnce());
    await chat.open("B");
    upload.resolve("private");
    await tick();
    expect(target.querySelector(".thumb")).toBeNull();
    await chat.open("A");
    await tick();
    action("Send").click();
    await vi.waitFor(() => expect(target.textContent).toContain("offline"));
    expect(target.querySelector(".thumb")).toBeTruthy();
    action("Send").click();
    await vi.waitFor(() => expect(target.querySelector(".thumb")).toBeNull());
    const token = send.mock.calls[0][4];
    expect(token).toMatch(/^[a-f0-9]{32}$/);
    expect(send.mock.calls).toEqual([["A", "", ["seat"], ["private"], token], ["A", "", ["seat"], ["private"], token]]);
    const later = deferred<string>();
    add.mockReturnValueOnce(later.promise);
    pasteFixture("items");
    await vi.waitFor(() => expect(add).toHaveBeenCalledTimes(2));
    action("Adding… Cancel").click();
    later.resolve("cancelled");
    await tick();
    expect(target.querySelector(".thumb")).toBeNull();
  } finally { await unmount(component); app.accounts = accounts; }
});

it("shows when each saved assistant reply arrived in project chat, and nothing on other messages", async () => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"], now: new Date(2026, 11, 24, 23, 59, 50) });
  const project = { id: "A", coordinator_account_id: "c", reviewer_account_id: null } as Project;
  const sent = new Date(2026, 11, 24, 15, 4).getTime();
  const item = (id: string, kind: string, created_at: number) => ({ id, thread_id: "c", kind, label: kind, text: id, data: null, status: null, ref: null, created_at });
  const coordinator = { id: "c", kind: "coordinator", project_id: "A", account_id: "c", generation: 2, status: "working", last_activity: null };
  vi.spyOn(api, "projectChat").mockResolvedValue({
    coordinator, reviewer: null, coordinator_running: true, reviewer_running: false, decisions: [], revision: "r", has_older: false,
    items: [item("question", "user", sent - 1000), item("answer", "assistant", sent), item("undated", "assistant", 0), item("note", "note", sent)],
  } as unknown as ProjectChat);
  const component = mount(ProjectChatView, { target, props: { project } });
  try {
    await vi.waitFor(() => expect(target.querySelector('[data-item="undated"]')).toBeTruthy());
    const times = () => [...target.querySelectorAll("time")];
    expect(times()).toHaveLength(1);
    expect(times()[0].closest("[data-item]")!.getAttribute("data-item")).toBe("answer");
    expect(times()[0].dateTime).toBe(new Date(sent).toISOString());
    const before = times()[0].textContent!;
    // A reply still being written has no time yet.
    events.get("thread-event")!({ thread_id: "c", account_id: "c", project_id: "A", generation: 2, kind: "delta", text: "partial", turn_id: "t", message_id: "m" });
    await vi.waitFor(() => expect(target.querySelector(".live")).toBeTruthy());
    expect(target.querySelector(".live time")).toBeNull();
    // Left open past midnight, the same reply gains its date.
    vi.advanceTimersByTime(30_000);
    await tick();
    expect(times()[0].textContent).not.toBe(before);
    expect(times()[0].textContent).toContain(before);
  } finally { await unmount(component); vi.useRealTimers(); }
});

it("shows a reply that finished offscreen once and whole, and never in the chat that was open", async () => {
  const project = { id: "A", coordinator_account_id: "c", reviewer_account_id: null } as Project;
  const seat = { id: "c", kind: "coordinator", project_id: "A", account_id: "c", generation: 2, status: "working", last_activity: null };
  const snapshot = (items: object[], revision: string) => ({ coordinator: seat, reviewer: null, items, decisions: [], revision, unchanged: false }) as unknown as ProjectChat;
  const item = { id: "m", thread_id: "c", kind: "assistant", label: "Claude", text: "First half, second half.", status: null, ref: null, data: null, created_at: 5 };
  const late = deferred<ProjectChat>();
  vi.spyOn(api, "projectChat").mockImplementation(async id => id === "A" ? snapshot([], "r1") : { ...snapshot([], "b"), coordinator: null } as ProjectChat);
  const open = (p: Project) => mount(ProjectChatView, { target, props: { project: p } });
  const send = (data: object) => events.get("thread-event")!({ thread_id: "c", account_id: "c", project_id: "A", generation: 2, ...data });
  const delta = (text: string) => send({ kind: "delta", text, message_id: "m", turn_id: "turn" });
  const count = () => target.textContent!.split("First half").length - 1;
  let component = open(project);
  try {
    await vi.waitFor(() => expect(api.projectChat).toHaveBeenCalled());
    await tick();
    delta("First half,");
    await vi.waitFor(() => expect(target.querySelector('.live[data-seat="c"] .md')?.textContent).toContain("First half,"));
    await unmount(component);
    component = open({ id: "B", coordinator_account_id: null, reviewer_account_id: null } as Project);
    await tick();
    delta(" second half.");
    send({ kind: "item", item });
    await tick();
    expect(count()).toBe(0);
    await unmount(component);
    vi.mocked(api.projectChat).mockReturnValue(late.promise);
    component = open(project);
    await tick();
    expect(count()).toBeLessThanOrEqual(1);
    late.resolve(snapshot([item], "r2"));
    await vi.waitFor(() => expect(target.querySelector('[data-item="m"] .md')?.textContent).toContain("First half, second half."));
    expect(count()).toBe(1);
    expect(target.querySelector(".live")).toBeNull();
  } finally {
    await unmount(component);
  }
});
