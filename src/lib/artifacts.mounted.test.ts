// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { api, type Artifact, type ChatView } from "./api.svelte";
import { chat } from "./chat.svelte";
import { fire } from "./devmock";
import { forgetHistory } from "./historyCache";
import { projects } from "./projects.svelte";
import { app, type View } from "./state.svelte";

let shell: ReturnType<typeof mount> | undefined;
const scrollTo = HTMLElement.prototype.scrollTo;
beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.spyOn(app, "load").mockResolvedValue();
  const [project] = await api.projectsList();
  projects.list = [project, { ...project, id: "p2", name: "Second" }];
  app.rightTab = "artifact";
  app.rightOpen = true;
});
afterEach(async () => {
  if (shell) await unmount(shell);
  shell = undefined;
  forgetHistory(null);
  projects.list = [];
  app.view = { kind: "ask" };
  app.rightTab = "workers";
  app.rightOpen = true;
  HTMLElement.prototype.scrollTo = scrollTo;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function start(view: View = { kind: "project", id: "p1", section: "chat" }) {
  app.view = view;
  shell = mount(App, { target: document.body });
  flushSync();
}
function deferred<T>() {
  let resolve!: (v: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
const button = (label: string) => [...document.querySelectorAll("button")].find(b => b.textContent.trim() === label)!;
const pane = () => document.querySelector(".pane");
const preview = () => pane()?.querySelector(".art .doc")?.textContent;
const version = () => pane()!.querySelector<HTMLSelectElement>('select[aria-label="Version"]')!;
const rendered = (text: string) => vi.waitFor(() => expect(preview()).toContain(text), { timeout: 2000 });

function artifact(id: string, project_id = "p1", latest = 1): Artifact {
  return {
    id, project_id, latest, title: id, kind: "md", lang: null, chat_id: null,
    source_kind: "thread", source_id: "coord", author_backend: "claude",
    author_label: "Coordinator", created_at: 1, updated_at: latest,
  };
}

// Only replace the project data source. App subscribes through the real
// onEvent -> mockListen path, including while RightPane is unmounted.
function catalog() {
  let rows: Artifact[] = [];
  const list = vi.spyOn(api, "artifactsList").mockImplementation(async project =>
    rows.filter(row => row.project_id === project));
  const read = vi.spyOn(api, "artifactRead").mockImplementation(async (id, n) => `${id} body ${n}`);
  vi.spyOn(api, "artifactGet").mockImplementation(async id => {
    const a = rows.find(row => row.id === id)!;
    return { artifact: a, versions: Array.from({ length: a.latest }, (_, i) =>
      ({ n: i + 1, note: null, author: null, created_at: i + 1 })) };
  });
  function publish(row: Artifact) {
    rows = [row, ...rows.filter(r => r.id !== row.id)];
    fire("artifact-changed", { id: row.id, project_id: row.project_id, chat_id: row.chat_id });
  }
  return { list, read, publish };
}

it("fills the open empty pane on creation and keeps a draft intact during subsequent changes", async () => {
  const { list, publish } = catalog();
  start();
  await vi.waitFor(() => expect(list).toHaveBeenCalledWith("p1"));
  expect(preview()).toBeUndefined();
  publish(artifact("Plan"));
  await rendered("Plan body 1");
  button("Edit").click();
  await tick();
  const draft = document.querySelector<HTMLTextAreaElement>('textarea[aria-label="Artifact content"]')!;
  draft.focus();
  draft.value = "unfinished";
  draft.dispatchEvent(new Event("input", { bubbles: true }));
  publish(artifact("Plan", "p1", 2));
  publish(artifact("Another"));
  await vi.waitFor(() => expect(version().options.length).toBe(2));
  expect(document.activeElement).toBe(draft);
  expect(draft.value).toBe("unfinished");
  expect(version().value).toBe("1");

  await unmount(shell!);
  shell = undefined;
  list.mockClear();
  publish(artifact("After unmount"));
  expect(list).not.toHaveBeenCalled();
});

it("surfaces MCP creations without switching tabs, stealing focus or replacing the active preview", async () => {
  const { list, publish } = catalog();
  app.rightTab = "workers";
  start();
  await vi.waitFor(() => expect(list).toHaveBeenCalledWith("p1"));
  const field = document.querySelector<HTMLTextAreaElement>('main textarea[aria-label="Message"]')!;
  field.focus();
  publish(artifact("First"));
  await vi.waitFor(() => expect(button("Artifact (1)")).toBeTruthy());
  expect(document.activeElement).toBe(field);
  expect(app.rightTab).toBe("workers");
  button("Artifact (1)").click();
  await rendered("First body 1");

  publish(artifact("Second"));
  await vi.waitFor(() => expect(pane()?.querySelector('select[aria-label="Artifact"]')?.textContent).toContain("Second"));
  expect(preview()).toContain("First body 1");
  const picker = pane()!.querySelector<HTMLSelectElement>('select[aria-label="Artifact"]')!;
  picker.value = "Second";
  picker.dispatchEvent(new Event("change", { bubbles: true }));
  await rendered("Second body 1");
  app.view = { kind: "project", id: "p1", section: "artifacts" };
  await tick();
  publish(artifact("Third"));
  await vi.waitFor(() => expect(document.querySelectorAll("main tbody tr")).toHaveLength(3));
  expect(preview()).toContain("Second body 1");
  button("Third").click();
  await rendered("Third body 1");
});

it("receives creation while collapsed and rejects slow versions without moving a historical selection", async () => {
  const { list, read, publish } = catalog();
  start();
  await vi.waitFor(() => expect(list).toHaveBeenCalledWith("p1"));
  document.querySelector<HTMLButtonElement>('button[aria-label="Hide pane"]')!.click();
  await tick();
  expect(pane()).toBeNull();
  list.mockClear();
  publish(artifact("Plan"));
  expect(list).toHaveBeenCalledWith("p1");
  await tick();
  expect(pane()).toBeNull();
  document.querySelector<HTMLButtonElement>('button[title="Show side pane"]')!.click();
  await rendered("Plan body 1");
  const slow = deferred<string>();
  read.mockReturnValueOnce(slow.promise);
  publish(artifact("Plan", "p1", 2));
  await vi.waitFor(() => expect(read).toHaveBeenCalledWith("Plan", 2));
  expect(button("Edit").disabled).toBe(true);
  publish(artifact("Plan", "p1", 3));
  await rendered("Plan body 3");
  slow.resolve("stale body 2");
  await tick();
  expect(preview()).toContain("Plan body 3");
  expect(version().value).toBe("3");
  version().value = "1";
  version().dispatchEvent(new Event("change", { bubbles: true }));
  await rendered("Plan body 1");
  publish(artifact("Plan", "p1", 4));
  await vi.waitFor(() => expect(version().options.length).toBe(4));
  expect(version().value).toBe("1");
  expect(preview()).toContain("Plan body 1");
});

it("ignores late snapshots, other projects and superseded requests after switching back", async () => {
  const { list, publish } = catalog();
  start();
  await vi.waitFor(() => expect(list).toHaveBeenCalledWith("p1"));
  const slow = deferred<Artifact[]>();
  list.mockReturnValueOnce(slow.promise);
  publish(artifact("A"));
  publish(artifact("B", "p2"));
  expect(list).not.toHaveBeenCalledWith("p2");
  app.view = { kind: "project", id: "p2", section: "artifacts" };
  await rendered("B body 1");
  publish(artifact("A", "p1", 2));
  expect(list).toHaveBeenLastCalledWith("p2");
  app.view = { kind: "project", id: "p1", section: "chat" };
  flushSync();
  expect(preview()).toBeUndefined();
  await rendered("A body 2");
  slow.resolve([artifact("stale")]);
  await tick();
  expect(preview()).toContain("A body 2");
  expect(pane()?.textContent).not.toContain("stale");
  const old = deferred<Artifact[]>();
  list.mockReturnValueOnce(old.promise);
  publish(artifact("A", "p1", 3));
  publish(artifact("A", "p1", 4));
  await rendered("A body 4");
  old.resolve([artifact("old")]);
  await tick();
  expect(preview()).toContain("A body 4");
});

it("opens a linked group reply and follows saves via devmock commands and the app listener", async () => {
  const id = await api.projectGroupStart("p1");
  app.rightOpen = false;
  start({ kind: "project", id: "p1", section: "group", chat: id });
  await vi.waitFor(() => expect(button("Open as artifact")).toBeTruthy());
  button("Open as artifact").click();
  await rendered("Two workers: terrain and props.");
  const [reply] = await api.artifactsList(null);
  expect(reply.chat_id).toBe(id);
  expect(await api.artifactsList("p1")).toEqual([]);
  await api.artifactSave(reply.id, "Updated plan", "Edit");
  await rendered("Updated plan");
  expect(version().value).toBe("2");
  app.view = { kind: "project", id: "p2", section: "group", chat: id };
  await tick();
  expect(preview()).toBeUndefined();
  app.view = { kind: "artifacts" };
  await tick();
  expect(document.querySelector("main tbody")?.textContent).toContain(reply.title);
});

it("does not reopen an Ask artifact over a different chat after a delayed creation", async () => {
  const { publish, list } = catalog();
  vi.spyOn(api, "chatGet").mockImplementation(async id => ({
    chat: { id, project_id: null, kind: "ask", title: id }, seats: [], messages: [
      { id: "reply-" + id, chat_id: id, speaker: "seat", text: "Note", label: "Seat", status: "done", exchange: 1 },
    ],
  } as unknown as ChatView));
  await chat.open("first");
  const delayed = deferred<Artifact>();
  const create = vi.spyOn(api, "artifactCreate").mockReturnValue(delayed.promise);
  app.rightOpen = false;
  start({ kind: "ask" });
  await vi.waitFor(() => expect(list).toHaveBeenCalledWith(null));
  button("Open as artifact").click();
  expect(create).toHaveBeenCalledOnce();
  await chat.open("second");
  const row: Artifact = { ...artifact("Private"), project_id: null, chat_id: "first", source_kind: "message" };
  publish(row);
  delayed.resolve(row);
  await tick();
  expect(app.rightOpen).toBe(false);
  app.rightOpen = true;
  await tick();
  expect(preview()).toBeUndefined();
  await chat.open("first");
  await rendered("Private body 1");
});

function askView(id: string, status: "running" | "done" = "done"): ChatView {
  const message = { chat_id: id, seat_id: "seat", speaker: "seat", label: "Seat", status: "done",
    created_at: 1, elapsed_ms: null, error: null } as const;
  return {
    chat: { id, project_id: null, kind: "ask", association_generation: 0, title: id, created_at: 1, updated_at: 1 },
    seats: [{ id: "seat", chat_id: id, account_id: "account", role: "ask", backend: "claude", label: "Seat", session_id: null }],
    messages: [
      { ...message, id: "source", exchange: 1, text: "Original" },
      { ...message, id: "reserved", exchange: 2, text: "Updated", status },
      { ...message, id: "other", exchange: 3, text: "Unrelated" },
    ],
    has_answer: true, running_group: false, revision: "", unchanged: false, has_older: false, latest_summary: null,
  };
}
const field = (name: string) => pane()?.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[aria-label="${name}"]`);
function typeIn(name: string, text: string) {
  const input = field(name)!;
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  return input;
}
async function openAskArtifact() {
  const { publish, list } = catalog();
  vi.spyOn(api, "accountLimits").mockResolvedValue([]);
  vi.spyOn(api, "chatsRecent").mockResolvedValue([]);
  const get = vi.spyOn(api, "chatGet").mockImplementation(async id => askView(id));
  await chat.init();
  await chat.open("A");
  start({ kind: "ask" });
  await vi.waitFor(() => expect(list).toHaveBeenCalledWith(null));
  const row: Artifact = { ...artifact("Plan"), project_id: null, chat_id: "A", source_kind: "message", source_id: "source" };
  publish(row);
  await rendered("Plan body 1");
  return { get, publish, row };
}

it.each(["before", "during", "after"])("saves one offscreen version when finished arrives %s the acknowledgement lookup", async when => {
  const { get } = await openAskArtifact();
  const sent = deferred<{ chat_id: string; reply_ids: string[] }>();
  const send = vi.spyOn(api, "askSend").mockReturnValue(sent.promise);
  const save = vi.spyOn(api, "artifactSave").mockResolvedValue(2);
  button("Ask to change…").click();
  await tick();
  typeIn("Requested change", "Update the plan");
  await tick();
  pane()!.querySelector<HTMLButtonElement>(".art .primary")!.click();
  await vi.waitFor(() => expect(send).toHaveBeenCalledWith("A", expect.stringContaining("Update the plan"), ["account"]));
  expect(get).toHaveBeenCalledWith("A", 1, undefined, "source", ["source"]);
  await chat.open("B");
  app.rightOpen = false;
  await tick();
  const prompt = document.querySelector<HTMLTextAreaElement>('textarea[aria-label="Prompt"]')!;
  prompt.focus();
  const first = deferred<ChatView>();
  if (when !== "before") get.mockReturnValueOnce(first.promise);
  const finish = (chat_id = "A", message_id = "reserved") => fire("chat-event", { kind: "finished", chat_id, message_id });
  if (when === "before") finish();
  sent.resolve({ chat_id: "A", reply_ids: ["reserved"] });
  await vi.waitFor(() => expect(get).toHaveBeenCalledWith("A", 1, undefined, "reserved", ["reserved"]));
  if (when !== "before") {
    finish("foreign");
    finish("A", "other");
    if (when === "after") {
      first.resolve(askView("A", "running"));
      await tick();
      expect(save).not.toHaveBeenCalled();
    }
    finish();
    finish();
    if (when === "during") first.resolve(askView("A", "running"));
  }
  await vi.waitFor(() => expect(save).toHaveBeenCalledWith("Plan", "Updated", "Changed on request", "Seat"));
  finish();
  await tick();
  expect(save).toHaveBeenCalledOnce();
  expect(chat.view?.chat.id).toBe("B");
  expect(app.rightOpen).toBe(false);
  expect(document.activeElement).toBe(prompt);
});

it("keeps the verified editor on refresh failure and restores scoped drafts only after revalidation", async () => {
  const { get, publish, row } = await openAskArtifact();
  button("Edit").click();
  await tick();
  typeIn("Artifact content", "Private draft");
  const note = typeIn("Change note", "Private note");
  note.focus();
  get.mockRejectedValueOnce(Error("offline"));
  await chat.reload(true);
  await tick();
  expect(chat.contextReady).toBe(false);
  expect(document.activeElement).toBe(note);
  expect(field("Artifact content")?.value).toBe("Private draft");
  await chat.open("B");
  publish({ ...row, id: "B plan", chat_id: "B" });
  await rendered("B plan body 1");
  expect(field("Change note")).toBeFalsy();
  publish({ ...row, latest: 2 });
  publish({ ...row, id: "Newer" });
  const verify = deferred<ChatView>();
  get.mockReturnValueOnce(verify.promise);
  const returning = chat.open("A");
  await tick();
  expect(field("Artifact content")).toBeFalsy();
  verify.resolve(askView("A"));
  await returning;
  await vi.waitFor(() => expect(field("Change note")?.value).toBe("Private note"));
  expect(field("Artifact content")?.value).toBe("Private draft");
  expect(version().value).toBe("1");
  button("Ask to change…").click();
  await tick();
  typeIn("Requested change", "Private request");
  app.rightOpen = false;
  await tick();
  app.rightOpen = true;
  await vi.waitFor(() => expect(field("Requested change")?.value).toBe("Private request"));
  get.mockRejectedValueOnce(Error("forbidden"));
  await chat.reload(true);
  await tick();
  expect(pane()?.querySelector(".art")).toBeNull();
  await chat.open("A");
  await rendered("Plan body 2");
  button("Edit").click();
  await tick();
  expect(field("Artifact content")?.value).toBe("Plan body 2");
  expect(field("Change note")?.value).toBe("");
  button("Ask to change…").click();
  await tick();
  expect(field("Requested change")?.value).toBe("");
});

it("discards an in-flight version and private notes on artifact denial", async () => {
  const { get, publish, row } = await openAskArtifact();
  const reply = deferred<ChatView>();
  get.mockImplementation(async (id, _limit, _known, after) => after === "reserved" ? reply.promise : askView(id));
  vi.spyOn(api, "askSend").mockResolvedValue({ chat_id: "A", reply_ids: ["reserved"] });
  const save = vi.spyOn(api, "artifactSave").mockResolvedValue(2);
  button("Ask to change…").click();
  await tick();
  typeIn("Requested change", "Make a version");
  await tick();
  pane()!.querySelector<HTMLButtonElement>(".art .primary")!.click();
  await vi.waitFor(() => expect(get).toHaveBeenCalledWith("A", 1, undefined, "reserved", ["reserved"]));
  button("Edit").click();
  await tick();
  typeIn("Change note", "Private");
  vi.mocked(api.artifactGet).mockRejectedValueOnce(Error("403 forbidden"));
  publish({ ...row, latest: 2 });
  await vi.waitFor(() => expect(pane()?.textContent).toContain("403 forbidden"));
  expect(field("Change note")).toBeFalsy();
  reply.resolve(askView("A"));
  app.rightOpen = false;
  await tick();
  app.rightOpen = true;
  await rendered("Plan body 2");
  expect(save).not.toHaveBeenCalled();
  button("Edit").click();
  await tick();
  expect(field("Change note")?.value).toBe("");
});
