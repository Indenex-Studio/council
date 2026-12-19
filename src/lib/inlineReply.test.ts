// @vitest-environment jsdom
import { expect, test, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import { jumpToQuote, registerTimeline, snapshot } from "./inlineReply";
import { chooseReply, draftFor } from "./replyDraft.svelte";
import { mockInvoke } from "./devmock";
import type { ChatView, ProjectChat, ThreadView } from "./api.svelte";
import QuotedMessage from "./QuotedMessage.svelte";

const raw = { id: "old", label: "Claude", text: "🐈".repeat(400) };

const source = { ...raw, reply_source: { ...snapshot(raw), revision: "rev" } };

test("switching conversations and failing a send preserve only the originating draft", async () => {
  const a = draftFor("ProjectChat:a");
  const b = draftFor("ProjectChat:b");
  const field = document.createElement("textarea");
  document.body.append(field);
  chooseReply(a, source, field);
  expect(document.activeElement).toBe(field);
  field.remove();
  a.text = "follow up";
  a.pending = [{ id: "pic", url: "fixture" }];
  expect(a.reply?.excerpt).toBe("🐈".repeat(320));
  expect(b.reply).toBeNull();
  expect(draftFor("ThreadView:a").reply).toBeNull();
  expect(await a.submit(async () => false)).toBe(false);
  expect(a.reply?.id).toBe("old");
  expect(a.text).toBe("follow up");
  const sent = a.submit(async (text, reply, ids) => {
    expect([text, reply, ids]).toEqual(["follow up", { id: "old", revision: "rev" }, ["pic"]]);
    return true;
  });
  b.text = "different";
  chooseReply(b, source);
  expect(await sent).toBe(true);
  expect(a.pending).toEqual([]);
  expect(a.reply).toBeNull();
  expect(b.text).toBe("different");
  expect(b.reply?.id).toBe("old");
  chooseReply(b, null);
  expect(b.reply).toBeNull();
});

test("quoted preview reveals paginated history, jumps, cancels and handles missing originals", async () => {
  const root = document.createElement("div");
  const old = document.createElement("article");
  old.dataset.item = source.id;
  old.scrollIntoView = vi.fn();
  const cancel = vi.fn();
  const reveal = vi.fn(async () => { await tick(); root.prepend(old); });
  const dispose = registerTimeline(root, reveal);
  const component = mount(QuotedMessage, { target: document.body, props: { quote: snapshot(source), scroller: root, cancel } });
  const jump = document.querySelector<HTMLButtonElement>('[title="Jump to original message"]')!;
  jump.click();
  await vi.waitFor(() => expect(old.scrollIntoView).toHaveBeenCalledOnce());
  expect(old.classList.contains("flash")).toBe(true);
  expect(reveal).toHaveBeenCalledOnce();
  document.querySelector<HTMLButtonElement>('[aria-label="Cancel reply"]')!.click();
  expect(cancel).toHaveBeenCalledOnce();
  dispose();
  old.remove();
  jump.click();
  await vi.waitFor(() => expect(jump.textContent).toContain("unavailable"));
  await unmount(component);
});

test("a late history response cannot jump in the next conversation", async () => {
  const root = document.createElement("div");
  const dispose = registerTimeline(root, async () => { await tick(); });
  const pending = jumpToQuote(root, source.id);
  dispose();
  const el = document.createElement("article");
  el.dataset.item = source.id;
  el.scrollIntoView = vi.fn();
  root.append(el);
  expect(await pending).toBe(false);
  expect(el.scrollIntoView).not.toHaveBeenCalled();
});

test("devmock persists project and worker replies and rejects foreign IDs", async () => {
  const text = "follow up";
  const c3 = (await mockInvoke<ProjectChat>("project_chat", { projectId: "p1" })).items.find(i => i.id === "c3")!.reply_source!;
  const i2 = (await mockInvoke<ThreadView>("thread_get", { id: "t1" })).items.find(i => i.id === "i2")!.reply_source!;
  await mockInvoke("project_chat_send", { projectId: "p1", text, replyTo: c3 });
  const project = await mockInvoke<ProjectChat>("project_chat", { projectId: "p1" });
  expect(project.items.at(-1)?.data.reply.id).toBe("c3");
  await expect(mockInvoke("project_chat_send", { projectId: "p2", text, replyTo: c3 })).rejects.toThrow("unavailable");
  await mockInvoke("thread_send", { id: "t1", text, replyTo: i2 });
  const thread = await mockInvoke<ThreadView>("thread_get", { id: "t1" });
  expect(thread.items.at(-1)?.data.reply.id).toBe("i2");
  await expect(mockInvoke("thread_send", { id: "t2", text, replyTo: i2 })).rejects.toThrow("unavailable");
});

test("retry replacing a source under the same ID requires reselection", async () => {
  const id = await mockInvoke<string>("project_group_start", { projectId: "p1" });
  const read = () => mockInvoke<ChatView>("chat_get", { id });
  const old = (await read()).messages[1];
  const draft = draftFor("GroupChat:" + id);
  chooseReply(draft, old);
  draft.text = "question";
  await mockInvoke("reply_retry", { messageId: old.id });
  await vi.waitFor(async () => expect((await read()).messages[1].text).not.toBe(""));
  await mockInvoke("reply_stop", { messageId: old.id });
  const post = () => draft.submit(async (text, replyTo) => {
    await mockInvoke("group_post", { chatId: id, text, replyTo });
    return true;
  });
  await expect(post()).rejects.toThrow("Select Reply again");
  expect(draft.reply).toEqual(old.reply_source);
  expect(draft.text).toBe("question");
  const updated = await read();
  expect(updated.messages).toHaveLength(3);
  chooseReply(draft, updated.messages[1]);
  expect(await post()).toBe(true);
  expect((await read()).messages.at(-1)?.reply).toEqual(updated.messages[1].reply_source);
});

test("Ask quotes survive reload and conversion to a group without nesting", async () => {
  const { chat_id: id } = await mockInvoke<{ chat_id: string }>("ask_send", { prompt: "first", accountIds: [] });
  const read = () => mockInvoke<ChatView>("chat_get", { id });
  const first = (await read()).messages[0];
  await mockInvoke("ask_send", { chatId: id, prompt: "second", accountIds: [], replyTo: first.reply_source });
  const second = (await read()).messages[1];
  expect(second.reply).toEqual(first.reply_source);
  await mockInvoke("group_start", { chatId: id });
  await mockInvoke("group_post", { chatId: id, text: "third", replyTo: second.reply_source });
  expect((await read()).messages.at(-1)?.reply).toEqual(second.reply_source);
});

test("ProjectChat focuses, cancels on Escape, retains a failed reply and sends only the ID and revision", async () => {
  const { default: ProjectChatView } = await import("../views/ProjectChat.svelte");
  const { api } = await import("./api.svelte");
  const [project] = await api.projectsList();
  const target = document.createElement("main");
  document.body.append(target);
  const scroll = HTMLElement.prototype.scrollTo;
  HTMLElement.prototype.scrollTo = vi.fn();
  const send = vi.spyOn(api, "projectChatSend").mockRejectedValueOnce(new Error("offline"));
  const view = mount(ProjectChatView, { target, props: { project } });
  try {
    const button = () => [...target.querySelectorAll<HTMLButtonElement>('[data-item="c3"] button')].find(b => b.textContent === "Reply");
    await vi.waitFor(() => expect(button()).toBeDefined());
    const field = target.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]')!;
    const key = (key: string) => field.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    const cancel = () => target.querySelector('[aria-label="Cancel reply"]');
    button()!.click();
    await tick();
    expect(document.activeElement).toBe(field);
    expect(cancel()).toBeTruthy();
    key("Escape");
    await tick();
    expect(cancel()).toBeNull();
    button()!.click();
    field.value = "what next?";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    key("Enter");
    await vi.waitFor(() => expect(target.textContent).toContain("offline"));
    expect(field.value).toBe("what next?");
    expect(cancel()).toBeTruthy();
    key("Enter");
    await vi.waitFor(() => expect(field.value).toBe(""));
    expect(send).toHaveBeenLastCalledWith(project.id, "what next?", [], { id: "c3", revision: expect.any(String) }, expect.any(String));
    expect(send.mock.calls[0][4]).toEqual(send.mock.calls[1][4]);
    expect(cancel()).toBeNull();
    await vi.waitFor(() => {
      const latest = [...target.querySelectorAll(".user")].at(-1);
      expect(latest?.textContent).toContain("what next?");
      expect(latest?.querySelector('[title="Jump to original message"]')?.textContent).toContain("Started two workers");
    });
  } finally {
    await unmount(view);
    send.mockRestore();
    HTMLElement.prototype.scrollTo = scroll;
    target.remove();
  }
});

test("a lost response retries the same send, then identical new messages get distinct IDs", async () => {
  const draft = draftFor("ProjectChat:lost");
  const ids: string[] = [];
  const post = () => draft.submit(async (text, replyTo, images, sendId) => {
    ids.push(sendId);
    await mockInvoke("project_chat_send", { projectId: "lost", text, replyTo, images, sendId });
    return ids.length !== 1;
  });
  draft.text = "hello";
  expect(await post()).toBe(false);
  expect(await post()).toBe(true);
  draft.text = "hello";
  expect(await post()).toBe(true);
  expect(ids[0]).toBe(ids[1]);
  expect(ids[2]).not.toBe(ids[1]);
  expect((await mockInvoke<ProjectChat>("project_chat", { projectId: "lost" })).items).toHaveLength(2);
});

test("edits after a failure start a new attempt", async () => {
  const draft = draftFor("ThreadView:edited");
  const ids = new Set<string>();
  const fail = () => draft.submit(async (_, __, ___, id) => { ids.add(id); return false; });
  draft.text = "first";
  await fail();
  draft.text = "second";
  await fail();
  chooseReply(draft, source);
  await fail();
  expect(ids.size).toBe(3);
});

test("ProjectChat quote clicks expand a paginated view before locating the original", async () => {
  const { default: ProjectChatView } = await import("../views/ProjectChat.svelte");
  const { api } = await import("./api.svelte");
  const [project] = await api.projectsList();
  const full = await api.projectChat(project.id);
  const original = full.items.find(i => i.id === "c3")!;
  const reply = { ...full.items[0], id: "page-end", text: "follow up", data: { reply: original.reply_source } };
  const load = vi.spyOn(api, "projectChat")
    .mockResolvedValueOnce({ ...full, items: [reply], has_older: true })
    .mockResolvedValue({ ...full, items: [original, reply], has_older: false });
  const target = document.createElement("main");
  document.body.append(target);
  const { scrollTo, scrollIntoView } = HTMLElement.prototype;
  HTMLElement.prototype.scrollTo = vi.fn();
  HTMLElement.prototype.scrollIntoView = vi.fn();
  const view = mount(ProjectChatView, { target, props: { project } });
  try {
    const quote = () => target.querySelector<HTMLButtonElement>('[title="Jump to original message"]');
    await vi.waitFor(() => expect(quote()).toBeTruthy());
    expect(target.querySelector('[data-item="c3"]')).toBeNull();
    quote()!.click();
    await vi.waitFor(() => expect(target.querySelector('[data-item="c3"].flash')).toBeTruthy());
    expect(load).toHaveBeenCalledTimes(2);
    expect(HTMLElement.prototype.scrollIntoView).toHaveBeenCalledOnce();
  } finally {
    await unmount(view);
    load.mockRestore();
    Object.assign(HTMLElement.prototype, { scrollTo, scrollIntoView });
    target.remove();
  }
});

test("reloaded bubbles expose every seat outcome and never imply a model finished", async () => {
  const { default: DeliveryStatus } = await import("./DeliveryStatus.svelte");
  const target = document.createElement("div");
  const base = (await mockInvoke<ThreadView>("thread_get", { id: "t1" })).items[0];
  const item = JSON.parse(JSON.stringify({ ...base, status: "sent", data: {
    recipient_names: { coordinator: "First", reviewer: "Second" },
    delivery: { coordinator: "sent", reviewer: "failed" },
  }}));
  const view = mount(DeliveryStatus, { target, props: { item } });
  expect(target.textContent).toContain("Coordinator (First) · Queued");
  expect(target.textContent).toContain("Reviewer (Second) · Failed");
  await unmount(view);
  for (const [status, label] of [["sending", "Delivery unconfirmed"], ["failed", "Failed"], ["sent", "Queued"]]) {
    const bubble = mount(DeliveryStatus, { target, props: { item: { ...base, status }, worker: true } });
    expect(target.textContent).toContain("Worker · " + label);
    await unmount(bubble);
  }
});

test("changing the group recipient cannot turn a retry into a new send", async () => {
  const id = await mockInvoke<string>("project_group_start", { projectId: "p1" });
  const group = await mockInvoke<ChatView>("chat_get", { id });
  const draft = draftFor("GroupChat:" + id);
  draft.text = "which one?";
  const send = () => draft.submit(async (text, replyTo, _, sendId) => {
    await mockInvoke("group_post", { chatId: id, text, replyTo, sendId, only: draft.recipient || null });
    return false;
  });
  await send();
  draft.recipient = group.seats[0].id;
  await expect(send()).rejects.toThrow("Recipients changed");
  const after = await mockInvoke<ChatView>("chat_get", { id });
  expect(after.messages.length).toBe(group.messages.length + 1);
});

test("failed first send reveals new seat receipts without overwriting the next draft", async () => {
  const { default: ProjectChatView } = await import("../views/ProjectChat.svelte");
  const { api } = await import("./api.svelte");
  const [project] = await api.projectsList();
  const full = await api.projectChat(project.id);
  const failed = { ...full.items[0], text: "first", data: { delivery: { coordinator: "sent", reviewer: "failed" } } };
  const read = vi.spyOn(api, "projectChat")
    .mockResolvedValueOnce({ ...full, coordinator: null, reviewer: null, decisions: [], items: [] })
    .mockResolvedValue({ ...full, items: [failed] });
  let reject!: (reason: Error) => void;
  const send = vi.spyOn(api, "projectChatSend").mockImplementation(() => new Promise<void>((_, fail) => { reject = fail; }));
  const target = document.createElement("main");
  document.body.append(target);
  const scroll = HTMLElement.prototype.scrollTo;
  HTMLElement.prototype.scrollTo = vi.fn();
  const view = mount(ProjectChatView, { target, props: { project } });
  try {
    await vi.waitFor(() => expect(read).toHaveBeenCalledOnce());
    const field = target.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]')!;
    const type = (value: string) => {
      field.value = value;
      field.dispatchEvent(new Event("input", { bubbles: true }));
    };
    type("first");
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(send).toHaveBeenCalledOnce();
    type("next draft");
    reject(new Error("reviewer offline"));
    await vi.waitFor(() => expect(target.textContent).toContain("Reviewer · Failed"));
    expect(target.textContent).toContain("Coordinator · Queued");
    expect(target.textContent).toContain("reviewer offline");
    expect(field.value).toBe("next draft");
    expect(read).toHaveBeenCalledTimes(2);
  } finally {
    await unmount(view);
    read.mockRestore();
    send.mockRestore();
    HTMLElement.prototype.scrollTo = scroll;
    target.remove();
  }
});

test("a late failed send cannot reopen or refresh a different visit", async () => {
  const { projects } = await import("./projects.svelte");
  const { api } = await import("./api.svelte");
  const full = await api.projectChat("p1");
  const read = vi.spyOn(api, "projectChat").mockResolvedValue(full);
  try {
    await projects.openChat("p1");
    let fail!: (e: Error) => void;
    const pending = projects.sendChat("p1", () => new Promise<void>((_, reject) => { fail = reject; }));
    await projects.openChat("p2");
    projects.error = "current visit";
    fail(new Error("old visit"));
    expect(await pending).toBe(false);
    expect(projects.chatProject).toBe("p2");
    expect(projects.error).toBe("current visit");
    expect(read).toHaveBeenCalledTimes(2);
  } finally {
    await projects.openChat(null);
    projects.error = null;
    read.mockRestore();
  }
});

test("ProjectChat can stop the attached reviewer after clearing and the old coordinator after switching back", async () => {
  const { default: ProjectChatView } = await import("../views/ProjectChat.svelte");
  const { api } = await import("./api.svelte");
  const [initial] = await api.projectsList();
  const project = { ...initial, coordinator_account_id: "a1", reviewer_account_id: null };
  const full = await api.projectChat(project.id);
  const previous = { id: "r1", account_id: "a3", generation: 3 };
  const original = { id: "c1", account_id: "a1", generation: 5 };
  const read = vi.spyOn(api, "projectChat").mockResolvedValue({
    ...full, reviewer_running: true, coordinator_running: true,
    reviewer_runner: previous, coordinator_runner: original,
    reviewer: { ...full.reviewer!, generation: 4 },
    coordinator: { ...full.coordinator!, generation: 7, status: "working" },
  });
  const stop = vi.spyOn(api, "seatStop").mockResolvedValue(undefined);
  const target = document.createElement("main");
  document.body.append(target);
  const scroll = HTMLElement.prototype.scrollTo;
  HTMLElement.prototype.scrollTo = vi.fn();
  const view = mount(ProjectChatView, { target, props: { project } });
  try {
    const button = (kind: string) => target.querySelector<HTMLButtonElement>(`[aria-label="Stop previous ${kind}"]`);
    await vi.waitFor(() => expect(button("reviewer")).toBeTruthy());
    expect(target.textContent).not.toContain("Interrupt");
    button("reviewer")!.click();
    button("coordinator")!.click();
    expect(stop.mock.calls).toEqual([[project.id, "reviewer", previous], [project.id, "coordinator", original]]);
  } finally {
    await unmount(view);
    read.mockRestore();
    stop.mockRestore();
    HTMLElement.prototype.scrollTo = scroll;
    target.remove();
  }
});

test("seat control API never transfers a stale Stop to a replacement mock runner", async () => {
  const { api } = await import("./api.svelte");
  const id = "control-fixture";
  const old = (await api.projectChat(id)).coordinator_runner!;
  await api.seatStop(id, "coordinator", old);
  expect((await api.projectChat(id)).coordinator_running).toBe(false);
  await api.projectChatSend(id, "restart");
  const replacement = (await api.projectChat(id)).coordinator_runner!;
  expect(replacement.generation).toBeGreaterThan(old.generation);
  await expect(api.seatStop(id, "coordinator", old)).rejects.toThrow("changed");
  expect((await api.projectChat(id)).coordinator_running).toBe(true);
  await api.seatStop(id, "coordinator", replacement);
});

test("generic controls reject project seats and still accept workers", async () => {
  const { api } = await import("./api.svelte");
  for (const control of [api.threadStop, api.threadInterrupt]) {
    for (const id of ["c1", "r1"]) await expect(control(id)).rejects.toThrow("Only workers");
    await expect(control("t1")).resolves.toBeNull();
  }
});
