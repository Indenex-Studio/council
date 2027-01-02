// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import Assistant from "../views/Assistant.svelte";
import ProjectTimeline from "../views/ProjectTimeline.svelte";
import Knowledge from "../views/Knowledge.svelte";
import Sidebar from "./Sidebar.svelte";
import { assistant } from "./assistant.svelte";
import { api, type Item, type Project, type ProjectChat, type Thread } from "./api.svelte";
import RightPane from "./RightPane.svelte";
import { trail } from "./back.svelte";
import { forgetHistory } from "./historyCache";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";

const heard = vi.hoisted(() => new Map<string, () => void>());
vi.hoisted(() => Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }));
vi.mock("@tauri-apps/api/core", async original => ({ ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: (event: { payload: unknown }) => void) => {
    if (!heard.has(name)) heard.set(name, () => cb({ payload: {} }));
    return () => {};
  },
}));

const own = { id: "own", name: "Assistant", coordinator_account_id: "lead", reviewer_account_id: null, both_reply: false } as Project;
const line = (id: string, kind: Item["kind"], text: string, at: number): Item =>
  ({ id, thread_id: "seat", kind, label: kind === "user" ? "You" : "Claude", text, data: null, ref: null, status: null, created_at: at });
const view = (account = "lead"): ProjectChat => ({
  coordinator: { id: "seat", kind: "coordinator", account_id: account, project_id: "own", backend: "claude", generation: 1, status: "idle" } as Thread,
  reviewer: null, coordinator_running: true, reviewer_running: false, decisions: [],
  items: [line("q", "user", "Is the bridge done?", 1), line("a", "assistant", "Not yet.", 2)], has_older: false, revision: "v1", unchanged: false,
});

const target = document.createElement("main");
let shown: ReturnType<typeof mount>;
const settle = async () => { await vi.advanceTimersByTimeAsync(0); flushSync(); };

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  app.accounts = [{ id: "lead", name: "Lead", kind: "claude", folder: null }, { id: "other", name: "Other", kind: "codex", folder: null }];
  app.view = { kind: "assistant" };
  document.body.append(target);
});
afterEach(async () => {
  await unmount(shown);
  target.replaceChildren();
  target.remove();
  forgetHistory(null);
  assistant.project = null;
  assistant.error = null;
  trail.studio = trail.plan = null;
  projects.list = [];
  projects.openDecisions = [];
  app.rightTab = "workers";
  app.view = { kind: "ask" };
  app.accounts = [];
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

it("is a chat of its own, without what only a project has", async () => {
  vi.spyOn(api, "assistantProject").mockResolvedValue(own);
  vi.spyOn(api, "projectChat").mockResolvedValue(view());
  const send = vi.spyOn(api, "projectChatSend").mockResolvedValue(undefined as never);
  shown = mount(Assistant, { target });
  await settle();
  expect(target.querySelector("h1")?.textContent).toBe("Assistant");
  expect(target.textContent).toContain("Not yet.");
  expect(target.textContent).not.toMatch(/Coordinator|New thread|Second seat|Park|Save to Knowledge|New project\?/);
  const box = target.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]')!;
  expect(box.placeholder).toBe("Ask about any project…");
  box.value = "And the site?";
  box.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  target.querySelector<HTMLButtonElement>('button[aria-label="Send"]')!.click();
  await settle();
  expect(send.mock.calls[0].slice(0, 2)).toEqual(["own", "And the site?"]);
});

it("follows its move to another account", async () => {
  const project = vi.spyOn(api, "assistantProject").mockResolvedValue(own);
  vi.spyOn(api, "projectChat").mockResolvedValue(view("other"));
  shown = mount(Assistant, { target });
  await settle();
  project.mockResolvedValue({ ...own, coordinator_account_id: "other" });
  heard.get("projects-changed")!();
  await settle();
  expect(target.querySelector<HTMLSelectElement>('select[aria-label="Assistant account"]')!.value).toBe("other");
});

it("says what went wrong and tries again", async () => {
  const project = vi.spyOn(api, "assistantProject").mockRejectedValueOnce("database is busy").mockResolvedValue(own);
  vi.spyOn(api, "projectChat").mockResolvedValue(view());
  shown = mount(Assistant, { target });
  await settle();
  expect(target.querySelector('[role="alert"]')?.textContent).toBe("database is busy");
  target.querySelector("button")!.click();
  await settle();
  expect(project).toHaveBeenCalledTimes(2);
  expect(target.querySelector("h1")?.textContent).toBe("Assistant");
});

it("opens from the rail in any project", async () => {
  app.view = { kind: "ask" };
  shown = mount(Sidebar, { target });
  await settle();
  const button = [...target.querySelectorAll("button")].find(b => b.textContent?.includes("Assistant"))!;
  button.click();
  await settle();
  expect(app.view).toEqual({ kind: "assistant" });
  expect(button.getAttribute("aria-current")).toBe("page");
});

it("is told which page it is beside", async () => {
  vi.spyOn(api, "assistantProject").mockResolvedValue(own);
  vi.spyOn(api, "projectChat").mockResolvedValue(view());
  const send = vi.spyOn(api, "projectChatSend").mockResolvedValue(undefined as never);
  projects.list = [{ id: "g", name: "Game" } as Project];
  app.view = { kind: "project", id: "g", section: "design" };
  trail.studio = { projectId: "g", place: { tab: "plan" } };
  trail.plan = { projectId: "g", spot: { view: "board", card: "c", part: null, doc: null, name: "card #12 “Rain”" } };
  assistant.show();
  shown = mount(RightPane, { target });
  await settle();
  expect(target.querySelector('[role="tab"][aria-selected="true"]')?.textContent?.trim()).toBe("Assistant");
  expect(target.querySelector("p.on")?.textContent).toBe("You're on Game · Design · Plan · card #12 “Rain”");
  const box = target.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]')!;
  box.value = "Split this";
  box.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  target.querySelector<HTMLButtonElement>('button[aria-label="Send"]')!.click();
  await settle();
  expect(send.mock.calls[0].slice(0, 2)).toEqual(["own", "Split this"]);
  expect(send.mock.calls[0][7]).toBe("Game (project id g): Design, Plan, card #12 “Rain”");
  // Its own page shows the same chat, so the pane doesn't.
  app.view = { kind: "assistant" };
  await settle();
  expect(target.querySelector('textarea[aria-label="Message"]')).toBeNull();
});

it("shows on the rail that it waits for an answer", async () => {
  app.view = { kind: "ask" };
  shown = mount(Sidebar, { target });
  await settle();
  expect(target.querySelector(".assistant .dot")).toBeNull();
  projects.openDecisions = [{ id: "d", project_id: "00000000-0000-4000-8000-00000a551574", question: "In Game: …", answer: null } as never];
  await settle();
  expect(target.querySelector(".assistant .dot")).not.toBeNull();
});

it("leaves Find to the page beside it until the focus is in its chat", async () => {
  vi.spyOn(api, "assistantProject").mockResolvedValue(own);
  vi.spyOn(api, "projectChat").mockResolvedValue(view());
  const main = document.createElement("div");
  target.before(main);
  app.view = { kind: "project", id: "g", section: "chat" };
  const other = mount(ProjectTimeline, { target: main, props: { project: { ...own, id: "g", name: "Game" } } });
  assistant.show();
  shown = mount(RightPane, { target });
  await settle();
  const open = (at: HTMLElement) => at.querySelector('button[aria-label="Index"]')!.getAttribute("aria-expanded");
  const find = async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "f", ctrlKey: true, cancelable: true })); await settle(); };
  await find();
  expect([open(main), open(target)]).toEqual(["true", "false"]);
  main.querySelector<HTMLButtonElement>('button[aria-label="Index"]')!.click();
  await settle();
  target.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]')!.focus();
  await find();
  expect([open(main), open(target)]).toEqual(["false", "true"]);
  await unmount(other);
  main.remove();
});

it("is where a Knowledge entry it made came from", async () => {
  const entry = { id: "k", project_id: "g", kind: "note", title: "Rain", body: "Often.", tags: [], source_kind: "thread", source_id: "seat", source_url: null, by_label: "Assistant", pinned: false, created_at: 1, updated_at: 1 };
  vi.spyOn(api, "knowledgeOverview").mockResolvedValue({ counts: [["note", 1]], recent: [entry], docs: [] } as never);
  vi.spyOn(api, "knowledgeList").mockResolvedValue([entry] as never);
  app.view = { kind: "project", id: "g", section: "knowledge" };
  shown = mount(Knowledge, { target, props: { project: { ...own, id: "g", name: "Game" } } });
  await settle();
  const button = (text: string) => [...target.querySelectorAll("button")].find(b => b.textContent?.includes(text))!;
  button("Rain").click();
  await settle();
  button("Open where it came from").click();
  await settle();
  expect(app.view).toEqual({ kind: "assistant" });
});
