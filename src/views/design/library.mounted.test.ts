// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount, type Component } from "svelte";
import type { Project } from "../../lib/api.svelte";
import { api } from "../../lib/api.svelte";
import { sample } from "../../lib/design/sample";
import { Studio } from "../../lib/design/studio.svelte";
import type { Entry, Page, Snapshot } from "../../lib/design/types";
import SearchBox from "./SearchBox.svelte";
import Library from "./Library.svelte";
import Inspector from "./Inspector.svelte";
import Home from "./Home.svelte";

vi.mock("../../lib/design/adapt", async () => {
  const { sample } = await import("../../lib/design/sample");
  return { buildSnapshot: async (_: string, revision: string, label: string) => ({ ...sample, revision, label, pages: sample.pages.map(p => ({ ...p, markdown: p.markdown.replace("rank 8", "rank 14") })) }) };
});
vi.mock("../../lib/design/media", () => ({ mediaUrl: async () => "data:image/png;base64,AA" }));

const project = { id: "p", name: "Sample" } as Project;
const target = document.createElement("main");
let studio: Studio;
let shown: ReturnType<typeof mount> | undefined;
const settle = async () => { await new Promise(done => setTimeout(done, 60)); flushSync(); };
function show(view: Component<any>, snapshot: Partial<Snapshot> = {}, entries: Entry[] = [], id = "p") {
  studio = new Studio(id);
  studio.snapshot = { ...sample, ...snapshot };
  studio.state = { enabled: true, current: sample.revision, revisions: [{ id: "old", label: "Version 1", imported_at: 1, files: 1, bytes: 1 }, { id: sample.revision, label: "Version 2", imported_at: 2, files: 1, bytes: 1 }], entries };
  shown = mount(view, { target, props: { studio, project } });
  flushSync();
}
const hide = () => { if (shown) void unmount(shown); shown = undefined; };
const $ = <T extends HTMLElement>(s: string) => target.querySelector<T>(s)!;
const button = (text: string) => [...target.querySelectorAll("button")].find(b => b.textContent!.trim().startsWith(text))!;
const type = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => { el.value = value; el.dispatchEvent(new Event("input", { bubbles: true })); flushSync(); };
const press = (el: EventTarget, key: string, more: KeyboardEventInit = {}) => { const e = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...more }); el.dispatchEvent(e); flushSync(); return e; };

beforeEach(() => { document.body.append(target); localStorage.clear(); });
afterEach(() => { hide(); vi.restoreAllMocks(); target.remove(); });

it("searches with the keyboard alone and opens the exact heading", async () => {
  show(SearchBox);
  const input = $<HTMLInputElement>("input");
  expect(press(document.body, "/").defaultPrevented).toBe(true);
  expect(document.activeElement).toBe(input);
  expect(press(input, "/").defaultPrevented).toBe(false);
  type(input, "trade it");
  expect(input.getAttribute("aria-expanded")).toBe("true");
  const active = () => document.getElementById(input.getAttribute("aria-activedescendant")!)!;
  expect(active().textContent).toContain("Trade it");
  press(input, "Enter");
  expect(studio.place).toEqual({ tab: "library", subject: "first-trophy", anchor: "trade-it" });
  expect(input.getAttribute("aria-expanded")).toBe("false");

  input.focus();
  type(input, "fang");
  const first = active().id;
  press(input, "ArrowDown");
  expect(active().id).not.toBe(first);
  expect(target.querySelectorAll('[aria-selected="true"]')).toHaveLength(1);
  press(input, "ArrowUp");
  expect(active().id).toBe(first);
  press(input, "ArrowUp"); // Wraps to the last one.
  expect(active()).toBe([...target.querySelectorAll('[role="option"]')].at(-1));
  expect(press(input, "Escape").defaultPrevented).toBe(true);
  expect(input.getAttribute("aria-expanded")).toBe("false");
  expect(input.value).toBe("fang");
  press(input, "Escape");
  expect(input.value).toBe("");
  expect(press(input, "Escape").defaultPrevented).toBe(false);
});

it("brings back the filters of each project", () => {
  show(Library);
  const rows = () => [...target.querySelectorAll(".page-row .title")].map(e => e.firstChild!.textContent);
  expect(rows()).toHaveLength(4);
  const owner = $<HTMLSelectElement>('select[aria-label="Owner"]');
  owner.value = "Mara";
  owner.dispatchEvent(new Event("change", { bubbles: true }));
  type($<HTMLInputElement>(".filters input"), "market fee");
  expect(rows()).toEqual(["Where the coin goes"]);
  hide();
  show(Library);
  expect($<HTMLInputElement>(".filters input").value).toBe("market fee");
  expect(rows()).toEqual(["Where the coin goes"]);
  button("Show all").click();
  flushSync();
  expect(rows()).toHaveLength(4);
  hide();
  show(Library, {}, [], "another");
  expect($<HTMLInputElement>(".filters input").value).toBe("");
});

it("draws a page without anything it could run, and keeps its links inside the app", async () => {
  const evil: Page = { id: "evil", title: "Evil", path: "docs/sub/evil.md", headings: [{ id: "one", level: 1, title: "One" }, { id: "two", level: 2, title: "Two" }],
    markdown: "# One\n\n<script>window.hacked = 1</script>\n\n<img src=x onerror=\"window.hacked = 1\">\n\n[bad](javascript:window.hacked=1) [data](data:text/html,x) [file](file:///etc/passwd)\n\n![pic](https://example.com/track.png)\n\n## Two\n\n[page](../crafting.md#quality) [lost](gone.html) [here](#two) [web](https://example.com/a)\n" };
  show(Library, { pages: [...sample.pages, evil] });
  studio.go({ tab: "library", subject: "evil" });
  await settle();
  const text = $(".text");
  expect(text.querySelector("script, img, iframe, [onerror], [onclick]")).toBeNull();
  expect([...text.querySelectorAll("a[href]")].every(a => a.getAttribute("href")!.startsWith("https://example.com/"))).toBe(true);
  expect((window as { hacked?: number }).hacked).toBeUndefined();
  expect(text.textContent).toContain("Picture not in the import: pic");
  const link = (name: string) => [...text.querySelectorAll<HTMLElement>(".md a")].find(a => a.textContent === name)!;
  link("lost").click();
  flushSync();
  expect($(".notice").textContent).toContain("docs/sub/gone.html, which isn't part of the import");
  link("here").click();
  flushSync();
  expect(studio.place.anchor).toBe("two");
  await settle();
  expect(document.activeElement?.textContent).toBe("Two");
  press(link("page"), "Enter");
  expect(studio.place).toEqual({ tab: "library", subject: "crafting", anchor: "quality" });
});

it("compares a page with another stored version and says in words what changed", async () => {
  show(Library);
  studio.go({ tab: "library", subject: "first-trophy" });
  await settle();
  const select = $<HTMLSelectElement>(".compare select");
  select.value = "old";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect($(".sum").textContent!.replace(/\s+/g, " ")).toContain("From Version 1 to Sample, version 2: 1 line added, 1 line removed.");
  expect($(".removed").textContent).toContain("Removed:");
  expect($(".removed b").textContent).toBe("14");
  expect($(".added b").textContent).toBe("8");
});

it("saves notes with Ctrl+Enter and keeps unsaved text when something else is opened", async () => {
  const save = vi.spyOn(api, "designEntrySave").mockImplementation(async (_, e) => ({ ...e, id: e.id ?? "new", by: "You", created_at: 5, updated_at: 5 }) as never);
  show(Inspector);
  studio.go({ tab: "encyclopedia", subject: "fang" });
  flushSync();
  const box = () => $<HTMLTextAreaElement>('textarea[aria-label="New note"]');
  type(box(), "Half a thought");
  studio.openId("beast");
  flushSync();
  expect(box().value).toBe("");
  hide();
  show(Inspector);
  studio.openId("fang");
  flushSync();
  expect(box().value).toBe("Half a thought");

  save.mockRejectedValueOnce("Disk full");
  press(box(), "Enter", { ctrlKey: true });
  await settle();
  expect(target.textContent).toContain("Disk full");
  expect(box().value).toBe("Half a thought");

  press(box(), "Enter", { ctrlKey: true });
  await settle();
  expect(save).toHaveBeenLastCalledWith("p", { id: null, kind: "note", subject: "fang", revision: sample.revision, data: { text: "Half a thought" } });
  expect(box().value).toBe("");
  expect($(".note").textContent).toBe("Half a thought");

  button("Edit").click();
  await settle();
  type($<HTMLTextAreaElement>('textarea[aria-label="Edit note"]'), "A whole thought");
  press($('textarea[aria-label="Edit note"]'), "Enter", { metaKey: true });
  await settle();
  expect(save).toHaveBeenLastCalledWith("p", expect.objectContaining({ id: "new", data: { text: "A whole thought" } }));
  const remove = vi.spyOn(api, "designEntryDelete").mockResolvedValue(undefined as never);
  button("Delete").click();
  flushSync();
  expect(remove).not.toHaveBeenCalled();
  button("Delete").click();
  await settle();
  expect(remove).toHaveBeenCalledWith("p", "new");
  expect(target.querySelector(".note")).toBeNull();
});

it("shows where a record comes from, what is unknown, and its connections in words", () => {
  show(Inspector);
  studio.openId("dust");
  flushSync();
  expect(target.textContent).toContain("The files don't say whether this is in the game.");
  expect(target.textContent).toContain("Any recipe that uses it in the game");
  expect(target.textContent).toContain("Dropped by");
  expect(target.textContent).toContain("Name match, not confirmed");
  expect(target.textContent).toContain("data/records.json");
});

it("opens every view on a project without any design data", () => {
  const empty: Partial<Snapshot> = { records: [], edges: [], pages: [], media: [], quests: [], decisions: [], delivery: [], ranks: [], date: undefined, commits: {} };
  show(Home, empty);
  expect(target.textContent).toContain("no pages, items or pictures");
  expect(target.textContent).toContain("Nothing is waiting for you.");
  hide();
  show(Library, empty);
  expect(target.textContent).toContain("no design pages");
  hide();
  show(Inspector, empty);
  expect(target.textContent).toContain("Open an item, a page or a picture.");
});
