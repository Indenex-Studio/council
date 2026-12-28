// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { api } from "./api.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";
import { layout } from "./remote.svelte";

let shell: ReturnType<typeof mount>;
const tabs = () => Array.from(document.querySelectorAll<HTMLButtonElement>('nav[aria-label="Workspace"] button'));
const field = () => document.querySelector<HTMLTextAreaElement>("main .composer textarea")!;
function click(i: number) {
  flushSync(() => tabs()[i].click());
}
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
    "Command", "Focus", "Studio", "Operations", "Review", "Map", "Timeline", "Inbox", "Parking lot", "Appearance",
  ]);
  const editor = field();
  const history = document.querySelector<HTMLElement>("main .scroll")!;
  const reads = vi.mocked(api.projectChat).mock.calls.length;
  editor.focus();
  editor.value = "keep this";
  editor.dispatchEvent(new Event("input", { bubbles: true }));
  history.scrollTop = 87;
  click(1);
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
  for (const [index, section] of [[4,"review"], [5,"map"], [6,"timeline"], [7,"inbox"]] as const) {
    click(index);
    expect(app.view).toEqual({ kind: "project", id: "p1", section });
    expect(tabs()[index].getAttribute("aria-current")).toBe("page");
  }
  flushSync(() => projects.openDecisions = [{ project_id: "other", question: "Other project" } as typeof projects.openDecisions[number]]);
  expect(document.querySelector("main")?.textContent).not.toContain("Other project");
  click(0);
  expect(app.view).toEqual(thread);
});

it("carries a project tab through project selection and restores the desktop rail", () => {
  flushSync(() => { app.view = { kind: "ask" }; app.rightOpen = true; });
  flushSync(() => layout.narrow = true);
  expect(app.rightOpen).toBe(false);
  click(6);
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
    click(5);
    expect(document.querySelector('main [aria-label="Task map"]')).toBeTruthy();
    expect(document.querySelector('main [aria-label="Worker views"] [aria-pressed="true"]')?.textContent?.trim()).toBe("Map");
    seen.length = 0;
    tabs()[9].focus();
    expect(seen).toEqual(["Appearance"]);
  } finally {
    Reflect.deleteProperty(Element.prototype, "scrollIntoView");
  }
});
