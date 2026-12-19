// @vitest-environment jsdom
import { expect, test, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import ThreadView from "../views/ThreadView.svelte";
import ProjectChat from "../views/ProjectChat.svelte";
import { projects } from "./projects.svelte";
import { api, type Item, type Project, type ProjectChat as Chat, type Thread, type ThreadEvent } from "./api.svelte";

const events = vi.hoisted(() => new Map<string, (e: ThreadEvent) => void>());
vi.mock("./api.svelte", async original => ({
  ...await original<typeof import("./api.svelte")>(),
  onEvent: async (name: string, listener: (e: ThreadEvent) => void) => events.set(name, listener),
}));
vi.mock("./state.svelte", () => ({ app: { accounts: [], settings: null } }));

test("mounted chat and cached timeline expire before refresh and stay expired after a stale fetch", async () => {
  vi.useFakeTimers();
  HTMLElement.prototype.scrollTo = vi.fn();
  const project = { id: "p", name: "Demo", coordinator_account_id: "account" } as Project;
  const thread = { id: "seat", project_id: project.id, status: "waiting_for_you", kind: "coordinator" } as Thread;
  const card: Item = { id: "request", thread_id: thread.id, kind: "approval", label: "Bash",
    text: "Run?", status: "open", ref: null, data: null, created_at: 1 };
  const snapshot = (): Chat => ({ coordinator: { ...thread }, reviewer: null, coordinator_running: true,
    reviewer_running: false, coordinator_paused: false, reviewer_paused: false, decisions: [], items: [{ ...card }] });
  vi.spyOn(api, "projectsList").mockResolvedValue([]);
  vi.spyOn(api, "workersList").mockResolvedValue([]);
  vi.spyOn(api, "decisionsOpen").mockResolvedValue([]);
  const chat = vi.spyOn(api, "projectChat").mockImplementation(async () => snapshot());
  const get = vi.spyOn(api, "threadGet").mockImplementation(async () => ({
    thread: { ...thread }, items: [{ ...card }], running: true, delivery_paused: false, delivery: null, dirty: null,
  }));
  await projects.init();
  await projects.openThread(thread.id);
  const component = mount(ProjectChat, { target: document.body, props: { project } });
  try {
    await tick();
    await tick();
    const buttons = () => document.querySelectorAll(".appr button");
    expect(buttons()).toHaveLength(2);
    const dispatch = events.get("thread-event")!;
    dispatch({ kind: "item_updated", thread_id: thread.id, item: { ...card, status: "expired" } });
    await tick();
    expect(buttons()).toHaveLength(0);
    expect(document.querySelector(".appr")?.textContent).toContain("expired");
    expect(projects.chat?.items[0].status).toBe("expired");
    expect(projects.view?.items[0].status).toBe("expired");
    expect(chat).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(160);
    expect(chat).toHaveBeenCalledTimes(2);
    expect(projects.chat?.items[0].status).toBe("expired");
    expect(buttons()).toHaveLength(0);

    // Simulate a missed update for a second request. A status refresh must
    // repair both caches without dropping a newer streamed item.
    const second = { ...card, id: "second" };
    projects.chat!.items.push({ ...second });
    projects.view!.items.push({ ...second }, { ...card, id: "newer", kind: "assistant" });
    await tick();
    expect(buttons()).toHaveLength(2);
    get.mockResolvedValueOnce({ thread: { ...thread, status: "stopped" },
      items: [{ ...second, status: "expired" }], running: false, delivery_paused: true, dirty: null, delivery: null });
    dispatch({ kind: "status", thread_id: thread.id, status: "stopped" });
    await tick();
    await tick();
    expect(buttons()).toHaveLength(0);
    expect(projects.chat?.items[1].status).toBe("expired");
    expect(projects.view?.items[1].status).toBe("expired");
    expect(projects.view?.items[2].id).toBe("newer");
    expect(projects.view?.running).toBe(false);
  } finally {
    await unmount(component);
    vi.restoreAllMocks();
    vi.useRealTimers();
  }
});

test("queued thread hides Resume and preserves the original task until scheduled", async () => {
  const thread = { id: "queued", project_id: "demo", kind: "worker", backend: "claude",
    status: "queued", task: "Original task", profile: "read_only" } as Thread;
  vi.spyOn(api, "threadGet").mockResolvedValue({
    thread, items: [], running: false, delivery_paused: false, delivery: null, dirty: null,
  });
  const resume = vi.spyOn(api, "threadResume").mockResolvedValue(undefined);
  const component = mount(ThreadView, { target: document.body, props: { id: thread.id } });
  try {
    await tick();
    await tick();
    const buttons = () => Array.from(document.querySelectorAll("button"), b => b.textContent?.trim());
    expect(document.body.textContent).toContain("original task");
    expect(buttons()).not.toContain("Resume");
    expect(buttons()).not.toContain("Send");
    expect(projects.view?.thread.task).toBe("Original task");
    expect(resume).not.toHaveBeenCalled();
    projects.view!.thread.status = "stopped";
    await tick();
    expect(buttons()).toContain("Resume");
  } finally {
    await unmount(component);
    vi.restoreAllMocks();
  }
});

test("paused coordinator preserves a rejected draft and requires explicit Resume", async () => {
  const project = { id: "paused", name: "Demo", coordinator_account_id: "account" } as Project;
  const thread = { id: "seat", project_id: project.id, status: "idle", kind: "coordinator" } as Thread;
  let paused = true;
  vi.spyOn(api, "projectChat").mockImplementation(async () => ({
    coordinator: thread, reviewer: null, coordinator_running: true, reviewer_running: false,
    coordinator_paused: paused, reviewer_paused: false, items: [], decisions: [],
  }));
  const resume = vi.spyOn(api, "threadResume").mockImplementation(async () => { paused = false; });
  const send = vi.spyOn(api, "projectChatSend").mockRejectedValue(new Error("Resume this thread"));
  const component = mount(ProjectChat, { target: document.body, props: { project } });
  try {
    await tick();
    await tick();
    const button = (label: string) => Array.from(document.querySelectorAll("button")).find(b => b.textContent?.trim() === label);
    const draft = document.querySelector<HTMLTextAreaElement>("textarea[aria-label=Message]")!;
    draft.value = "Follow up";
    draft.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    button("Send")!.click();
    await tick();
    await tick();
    expect(send).toHaveBeenCalledOnce();
    expect(draft.value).toBe("Follow up");
    expect(resume).not.toHaveBeenCalled();
    const refresh = vi.spyOn(projects, "openChat");
    button("Resume")!.click();
    await vi.waitFor(() => expect(refresh).toHaveBeenCalledWith(project.id));
    await refresh.mock.results[0].value;
    await tick();
    expect(resume).toHaveBeenCalledWith(thread.id, null);
    expect(draft.value).toBe("Follow up");
    expect(button("Resume")).toBeUndefined();
  } finally {
    await unmount(component);
    vi.restoreAllMocks();
  }
});

test.each([
  { limited: true, edited: false },
  { limited: true, edited: true },
  { limited: false, edited: true },
  { limited: false, edited: false },
])("Claude chat preserves the current draft during send (limited=$limited, edited=$edited)", async ({ limited, edited }) => {
  const project = { id: "limit", name: "Demo", coordinator_account_id: "account" } as Project;
  const thread = { id: "claude-seat", project_id: project.id, backend: "claude", status: "working", kind: "coordinator" } as Thread;
  vi.spyOn(api, "projectChat").mockImplementation(async () => ({
    coordinator: { ...thread }, reviewer: null, coordinator_running: true, reviewer_running: false,
    coordinator_paused: false, reviewer_paused: false, items: [], decisions: [],
  }));
  let finish!: () => void;
  const send = vi.spyOn(api, "projectChatSend").mockImplementation(() => new Promise<void>((resolve, reject) => {
    finish = () => thread.status === "usage_limit" ? reject(new Error("Claude reached its usage limit")) : resolve();
  }));
  const component = mount(ProjectChat, { target: document.body, props: { project } });
  try {
    await tick();
    await tick();
    const button = Array.from(document.querySelectorAll("button")).find(b => b.textContent?.trim() === "Send")!;
    const draft = document.querySelector<HTMLTextAreaElement>("textarea[aria-label=Message]")!;
    const edit = (value: string) => {
      draft.value = value;
      draft.dispatchEvent(new Event("input", { bubbles: true }));
    };
    const submission = vi.spyOn(projects, "run");
    edit("Original");
    await tick();
    button.click();
    await tick();
    expect(send).toHaveBeenCalledWith(project.id, "Original", []);
    expect(button.disabled).toBe(true);
    if (edited) edit("Newer edits");
    thread.status = limited ? "usage_limit" : "idle";
    await projects.openChat(project.id);
    await tick();
    expect(projects.chat?.coordinator?.status).toBe(thread.status);
    finish();
    await submission.mock.results[0].value;
    await tick();
    expect(draft.value).toBe(edited ? "Newer edits" : limited ? "Original" : "");
    if (limited) expect(projects.error).toContain("usage limit");
    if (limited || edited) expect(button.disabled).toBe(false);
    expect(send).toHaveBeenCalledOnce();
  } finally {
    await unmount(component);
    vi.restoreAllMocks();
  }
});

test.each([
  { held: true, limited: false, edited: true },
  { held: true, limited: false, edited: false },
  { limited: true, edited: true },
  { limited: true, edited: false },
  { limited: false, edited: true },
  { limited: false, edited: false },
])("queued Claude worker send preserves unsent edits (held=$held, limited=$limited, edited=$edited)", async ({ held = false, limited, edited }) => {
  const thread = { id: "worker", project_id: "demo", kind: "worker", backend: "claude",
    status: held ? "idle" : "working", task: "Original task", profile: "read_only" } as Thread;
  vi.spyOn(api, "threadGet").mockImplementation(async () => ({
    thread: { ...thread }, items: [], running: true, delivery_paused: false, delivery: null, dirty: null,
  }));
  let finish!: () => void;
  const send = vi.spyOn(api, "threadSend").mockImplementation(() => new Promise<void>((resolve, reject) => {
    finish = () => {
      if (held) reject(new Error("This thread is waiting for owner review or a decision"));
      else if (thread.status === "usage_limit") reject(new Error("Claude reached its usage limit"));
      else resolve();
    };
  }));
  const component = mount(ThreadView, { target: document.body, props: { id: thread.id } });
  try {
    await tick();
    await tick();
    const button = Array.from(document.querySelectorAll("button")).find(b => b.textContent?.trim() === "Send")!;
    const draft = document.querySelector<HTMLTextAreaElement>("textarea[aria-label=Message]")!;
    const edit = (value: string) => {
      draft.value = value;
      draft.dispatchEvent(new Event("input", { bubbles: true }));
    };
    const submission = vi.spyOn(projects, "run");
    edit("Original");
    await tick();
    button.click();
    await tick();
    expect(button.disabled).toBe(true);
    expect(send).toHaveBeenCalledWith(thread.id, "Original");
    if (held) {
      thread.status = "starting";
      await projects.openThread(thread.id);
      await tick();
    }
    if (edited) edit("Newer edits");
    thread.status = limited ? "usage_limit" : "idle";
    await projects.openThread(thread.id);
    await tick();
    expect(draft.value).toBe(edited ? "Newer edits" : "Original");
    finish();
    await submission.mock.results[0].value;
    await tick();
    expect(draft.value).toBe(edited ? "Newer edits" : held || limited ? "Original" : "");
    if (held) expect(projects.error).toContain("owner review");
    if (limited) expect(projects.error).toContain("usage limit");
    expect(send).toHaveBeenCalledOnce();
  } finally {
    await unmount(component);
    vi.restoreAllMocks();
  }
});
