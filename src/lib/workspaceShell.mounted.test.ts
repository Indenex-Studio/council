// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { api } from "./api.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";
import { chat } from "./chat.svelte";
import { layout } from "./remote.svelte";

let shell: ReturnType<typeof mount>;
const tabs = () => Array.from(document.querySelectorAll<HTMLButtonElement>('nav[aria-label="Workspace"] button'));
/** Clicks a tab, inside its category's menu if it is in one. */
function pick(name: string, category?: string) {
  if (category) flushSync(() => tabs().find(t => t.firstChild!.textContent!.trim() === category)!.click());
  flushSync(() => tabs().find(t => t.firstChild!.textContent!.trim() === name)!.click());
}
const current = () => tabs().find(t => t.hasAttribute("aria-current"))?.textContent?.trim().replace(/\s+/g, " ");
const field = () => document.querySelector<HTMLTextAreaElement>("main .composer textarea")!;
function key(k: string, ctrlKey = false) {
  flushSync(() => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: k, ctrlKey, bubbles: true, cancelable: true })));
}

beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  vi.spyOn(api, "projectChat");
  vi.spyOn(api, "projectChatSend");
  vi.spyOn(api, "decisionAnswer");
  vi.spyOn(api, "threadCreate");
  projects.list = await api.projectsList();
  await projects.loadWorkers();
  app.view = { kind: "project", id: "p1", section: "chat" };
  app.rightOpen = false;
  shell = mount(App, { target: document.body });
  flushSync();
  await tick();
});

afterEach(async () => {
  await unmount(shell);
  expect(api.projectChatSend).not.toHaveBeenCalled();
  expect(api.decisionAnswer).not.toHaveBeenCalled();
  expect(api.threadCreate).not.toHaveBeenCalled();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  app.switcherOpen = layout.narrow = false;
});

it("keeps the same composer, scroll container and request through Focus and layered Escape", async () => {
  expect(tabs().map(t => t.firstChild?.textContent?.trim())).toEqual([
    "Command", "Focus", "Work", "Inbox", "Library", "Usage",
  ]);
  const editor = field();
  const history = document.querySelector<HTMLElement>("main .scroll")!;
  const reads = vi.mocked(api.projectChat).mock.calls.length;
  editor.focus();
  editor.value = "keep this";
  editor.dispatchEvent(new Event("input", { bubbles: true }));
  history.scrollTop = 87;
  pick("Focus");
  expect(document.querySelector(".shell.focused")).toBeTruthy();
  key("k", true);
  await tick();
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Search");
  key("Escape");
  await tick();
  expect(app.switcherOpen).toBe(false);
  expect(document.querySelector(".shell.focused")).toBeTruthy();
  key("Escape");
  await tick();
  expect(document.activeElement).toBe(editor);
  expect(document.querySelector(".shell.focused")).toBeNull();
  expect(app.rightOpen).toBe(false);
  expect(field()).toBe(editor);
  expect(field().value).toBe("keep this");
  expect(document.querySelector("main .scroll")).toBe(history);
  expect(history.scrollTop).toBe(87);
  expect(api.projectChat).toHaveBeenCalledTimes(reads);
});

it("returns from project tabs to a worker deep link and keeps the inbox project scoped", () => {
  const thread = { kind: "thread", id: "t1", projectId: "p1" } as const;
  flushSync(() => app.view = thread);
  for (const [name, section] of [["Review","review"], ["Map","map"], ["Timeline","timeline"], ["Inbox","inbox"]] as const) {
    pick(name, name === "Inbox" ? undefined : "Work");
    expect(app.view).toEqual({ kind: "project", id: "p1", section });
    expect(current()).toBe(name === "Inbox" ? "Inbox" : `Work · ${name}`);
  }
  flushSync(() => projects.openDecisions = [{ project_id: "other", question: "Other project" } as typeof projects.openDecisions[number]]);
  expect(document.querySelector("main")?.textContent).not.toContain("Other project");
  pick("Command");
  expect(app.view).toEqual(thread);
});

it("carries a project tab through project selection and restores the desktop rail", () => {
  flushSync(() => { app.view = { kind: "ask" }; app.rightOpen = true; });
  flushSync(() => layout.narrow = true);
  expect(app.rightOpen).toBe(false);
  pick("Timeline", "Work");
  expect(document.querySelector("details[open]")).toBeTruthy();
  flushSync(() => document.querySelector<HTMLButtonElement>(".switcher .project")!.click());
  expect(app.view).toEqual({ kind: "project", section: "timeline", id: projects.list[0].id });
  flushSync(() => layout.narrow = false);
  expect(app.rightOpen).toBe(true);
});

it("opens the worker map from the Map tab and scrolls a focused tab into view", async () => {
  const seen: string[] = [];
  Element.prototype.scrollIntoView = function () { seen.push(this.textContent!.trim()); };
  try {
    pick("Map", "Work");
    expect(document.querySelector('main [aria-label="Task map"]')).toBeTruthy();
    expect(document.querySelector('main [aria-label="Worker views"] [aria-pressed="true"]')?.textContent?.trim()).toBe("Map");
    seen.length = 0;
    tabs()[4].focus();
    expect(seen).toEqual(["Library"]);
  } finally {
    Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  }
});

it("lists artifacts from the Library menu, for the open project or for all", () => {
  pick("Artifacts", "Library");
  expect(app.view).toEqual({ kind: "project", id: "p1", section: "artifacts" });
  expect(current()).toBe("Library · Artifacts");
  flushSync(() => [...document.querySelectorAll<HTMLButtonElement>("main button")].find(b => b.textContent === "All artifacts")!.click());
  expect(app.view).toEqual({ kind: "artifacts" });
  expect(current()).toBe("Library · Artifacts");
  flushSync(() => app.view = { kind: "ask" });
  pick("Artifacts", "Library");
  expect(app.view).toEqual({ kind: "artifacts" });
});

it("closes an open category with Escape, a click elsewhere or a choice, and keeps the focus", async () => {
  const menu = () => document.querySelector("header nav .menu");
  const work = tabs()[2];
  const open = () => { work.focus(); flushSync(() => work.click()); expect(menu()).toBeTruthy(); };
  open();
  key("Escape");
  await tick();
  expect([menu(), document.activeElement]).toEqual([null, work]);
  open();
  flushSync(() => document.querySelector("main")!.dispatchEvent(new Event("pointerdown", { bubbles: true })));
  expect(menu()).toBeNull();
  pick("Map", "Work");
  expect([menu(), document.activeElement]).toEqual([null, work]);
});

it("opens Settings from the cog beside the project picker, and lists usage beside Library", async () => {
  app.settings = await api.settingsGet();
  app.accounts = await api.accountsList();
  await app.refreshStatus();
  const cog = document.querySelector<HTMLButtonElement>('header button[aria-label="Settings"]')!;
  expect(cog.previousElementSibling?.matches("details.sidebar")).toBe(true);
  flushSync(() => cog.click());
  expect(app.view).toEqual({ kind: "settings" });
  expect(cog.getAttribute("aria-current")).toBe("page");
  const { limits } = chat;
  chat.limits = { [app.accounts[0].id]: { used_pct: 42 } } as typeof limits;
  flushSync();
  const usage = tabs().find(t => t.firstChild!.textContent!.trim() === "Usage")!;
  expect(usage.querySelector(".dot.bad"), "one account is signed out").toBeTruthy();
  flushSync(() => usage.click());
  const rows = [...document.querySelectorAll<HTMLButtonElement>("header .acct")];
  expect(rows.map(r => [r.querySelector(".used")!.textContent, r.querySelector(".dot")!.className.match(/ok|bad/)![0]]))
    .toEqual([["42%", "ok"], ["Signed out", "bad"], ["Ready", "ok"]]);
  flushSync(() => rows[0].click());
  chat.limits = limits;
  const page = document.querySelector("main .settings")!;
  expect(page.querySelector("nav [aria-current]")?.textContent).toContain("Accounts");
  expect(page.textContent).toContain("Signed in");
  expect(page.textContent).toContain("Programs");
});

it("reaches the board, files, knowledge and project settings without the links at the foot of the rail", () => {
  for (const [name, category, section] of [["Board", "Work", "board"], ["Files", "Library", "files"], ["Knowledge", "Library", "knowledge"]] as const) {
    pick(name, category);
    expect(app.view).toEqual({ kind: "project", id: "p1", section });
  }
  flushSync(() => document.querySelector<HTMLButtonElement>('nav.sidebar [aria-label="Project settings"]')!.click());
  expect(app.view).toEqual({ kind: "project", id: "p1", section: "settings" });
});
