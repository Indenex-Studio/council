// @vitest-environment jsdom
// Continuity in the whole app: the place in a chat, Index jumps, and the keyboard focus around rails.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../../../App.svelte";
import { api, type IndexTopic, type Item } from "../../api.svelte";
import { forgetHistory } from "../../historyCache";
import { projects } from "../../projects.svelte";
import { layout } from "../../remote.svelte";
import { app } from "../../state.svelte";

const ROW = 100, HEIGHT = 300;
const $ = <T extends HTMLElement = HTMLElement>(css: string) => document.querySelector<T>(css);
const scroller = () => $("main .chat .scroll, main .thread .scroll")!;
const composer = () => $<HTMLTextAreaElement>("main .composer textarea")!;
/** A tab under the header. One inside a category is found by opening its menu. */
const tab = (name: string) => {
  const all = () => [...document.querySelectorAll<HTMLButtonElement>('nav[aria-label="Workspace"] button')];
  const find = () => all().find(b => b.firstChild!.textContent!.trim() === name);
  for (const c of all().filter(b => b.hasAttribute("aria-expanded"))) {
    if (find()) break;
    flushSync(() => c.click());
  }
  return find()!;
};

// jsdom has no layout. Every row of a chat is 100px, in a 300px window.
let layouts: Set<() => void>;
function geometry() {
  layouts = new Set();
  vi.stubGlobal("ResizeObserver", class {
    constructor(private run: () => void) { layouts.add(run); }
    observe() {} unobserve() {}
    disconnect() { layouts.delete(this.run); }
  });
  const chat = (el: Element) => el.matches("main .scroll");
  const prototype = HTMLElement.prototype;
  const inherited = prototype.getBoundingClientRect;
  vi.spyOn(prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (chat(this)) return new DOMRect(0, 0, 500, HEIGHT);
    const box = this.closest<HTMLElement>("main .scroll");
    if (!box) return inherited.call(this);
    let row: HTMLElement = this;
    while (row.parentElement !== box) row = row.parentElement!;
    return new DOMRect(0, [...box.children].indexOf(row) * ROW - box.scrollTop, 500, ROW);
  });
  vi.spyOn(prototype, "clientHeight", "get").mockImplementation(function (this: HTMLElement) { return chat(this) ? HEIGHT : 0; });
  vi.spyOn(prototype, "offsetHeight", "get").mockImplementation(() => ROW);
  vi.spyOn(Element.prototype, "scrollHeight", "get").mockImplementation(function (this: Element) {
    return chat(this) ? this.children.length * ROW : 0;
  });
}
async function settle() {
  for (let i = 0; i < 4; i++) {
    flushSync();
    await new Promise(done => setTimeout(done));
    for (const run of layouts) run();
  }
  await tick();
}
async function click(b: HTMLElement) {
  b.focus();
  b.click();
  await settle();
}
/** Where a message is in the chat's window. */
const at = (id: string) => $(`main [data-item="${id}"]`)!.getBoundingClientRect().top;
async function scrollTo(top: number) {
  scroller().scrollTop = top;
  scroller().dispatchEvent(new Event("scroll"));
  await settle();
}
const rows = (prefix: string, thread_id: string): Item[] => Array.from({ length: 20 }, (_, i) => ({
  id: prefix + i, thread_id, kind: i % 2 ? "assistant" : "user", label: "You", text: `${prefix} ${i}`,
  data: null, ref: null, status: null, created_at: i + 1,
}));

let shell: ReturnType<typeof mount>;
beforeEach(async () => {
  geometry();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  const chat = await api.projectChat("p1"), thread = await api.threadGet("t1");
  vi.spyOn(api, "projectChat").mockImplementation(async () => ({ ...chat, items: rows("p", chat.coordinator?.id ?? "c1"), has_older: false }));
  vi.spyOn(api, "threadGet").mockImplementation(async () => ({ ...thread, items: rows("w", "t1"), has_older: false }));
  projects.list = await api.projectsList();
  await projects.loadWorkers();
  app.view = { kind: "project", id: "p1", section: "chat" };
  app.rightOpen = false;
  app.rightTab = "workers";
  shell = mount(App, { target: document.body });
  await vi.waitFor(async () => { await settle(); expect($('main [data-item="p19"]')).toBeTruthy(); });
});
afterEach(async () => {
  await unmount(shell);
  forgetHistory(null);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  app.focusItem = null;
  layout.narrow = layout.navOpen = app.switcherOpen = false;
});

it("comes back to the same message and the same message box after another view", async () => {
  await scrollTo(530);
  const place = at("p6");
  composer().focus();
  await settle();
  // As the quick switcher does, which takes no tab's focus.
  app.view = { kind: "project", id: "p1", section: "parking" };
  await settle();
  expect($('main [data-item="p6"]')).toBeNull();
  app.view = { kind: "project", id: "p1", section: "chat" };
  await vi.waitFor(async () => { await settle(); expect(at("p6")).toBe(place); });
  expect(document.activeElement).toBe(composer());
});

it("leaves the focus on a tab that was clicked, and keeps the place", async () => {
  await scrollTo(530);
  const place = at("p6");
  composer().focus();
  await click(tab("Parking lot"));
  await click(tab("Command"));
  await vi.waitFor(async () => { await settle(); expect(at("p6")).toBe(place); });
  expect(document.activeElement).toBe(tab("Command"));
});

it("returns to each project's own last conversation", async () => {
  const thread = { kind: "thread", id: "t1", projectId: "p1" } as const;
  app.view = thread;
  await settle();
  app.view = { kind: "ask" };
  await settle();
  app.view = { kind: "project", id: "p1", section: "timeline" };
  await settle();
  await click(tab("Command"));
  expect(app.view).toEqual(thread);
});

it("opens an Index result in its own conversation only", async () => {
  vi.spyOn(api, "indexList").mockResolvedValue({ categories: [], tags: [], unindexed: 0, items: [{
    id: "topic", project_id: "p1", source_kind: "thread", source_id: "t1", item_id: "w4", title: "The fourth reply",
    category: "Work", tags: [], created_at: 1, updated_at: 1, source_label: "Thread", project_name: "Hearthwood", open_as: "thread",
  } satisfies IndexTopic] });
  app.view = { kind: "index" };
  await vi.waitFor(async () => { await settle(); expect(document.querySelector(".ix")!.textContent).toContain("The fourth reply"); });
  const result = [...document.querySelectorAll<HTMLButtonElement>(".ix button")].find(b => b.textContent!.includes("The fourth reply"))!;
  result.click();
  // Another chat gets there first. It opens at its latest and must not use up the jump.
  app.view = { kind: "project", id: "p1", section: "chat" };
  await vi.waitFor(async () => { await settle(); expect($('main [data-item="p19"]')).toBeTruthy(); });
  const end = scroller().scrollHeight - HEIGHT;
  await vi.waitFor(async () => { await settle(); expect(scroller().scrollTop).toBe(end); });
  app.view = { kind: "thread", id: "t1", projectId: "p1" };
  await vi.waitFor(async () => {
    await settle();
    expect(at("w4")).toBeGreaterThanOrEqual(0);
    expect(at("w4")).toBeLessThan(HEIGHT);
  });
});

it("gives the focus back to what opened the activity rail", async () => {
  const opener = composer();
  opener.focus();
  app.rightOpen = true;
  await settle();
  $(".pane button")!.focus();
  app.rightOpen = false;
  await settle();
  expect(document.activeElement).toBe(opener);
  // Closing it from outside the rail moves nothing.
  app.rightOpen = true;
  await settle();
  tab("Command").focus();
  app.rightOpen = false;
  await settle();
  expect(document.activeElement).toBe(tab("Command"));
});

it("lands on the threads button after a thread is picked in the phone rail", async () => {
  layout.narrow = true;
  await settle();
  const menu = $<HTMLButtonElement>(".brand")!;
  await click(menu);
  expect($("nav.sidebar")!.contains(document.activeElement)).toBe(true);
  app.view = { kind: "thread", id: "t1", projectId: "p1" };
  await settle();
  expect(layout.navOpen).toBe(false);
  expect(document.activeElement).toBe(menu);
});
