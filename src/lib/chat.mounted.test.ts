// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import { api, type ChatView, type Project, type ProjectChat } from "./api.svelte";
import { chat } from "./chat.svelte";
import { forgetHistory, historyCache } from "./historyCache";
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

it("keeps cached group actions unavailable until verification and passes the verified association", async () => {
  const view = {
    chat: { id: "G", project_id: "A", kind: "group", title: "Group" },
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
