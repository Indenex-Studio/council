// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
vi.mock("../../lib/api.svelte", () => ({ onEvent: async () => () => {}, api: {} }));
import { sample } from "../../lib/design/sample";
import { GROUPS, Studio, TABS, type Tab } from "../../lib/design/studio.svelte";
import { closeTopLayer } from "../../lib/layers";
import DesignNav from "./DesignNav.svelte";

let shown: ReturnType<typeof mount> | undefined, studio: Studio;
beforeEach(() => localStorage.clear());
afterEach(() => { if (shown) void unmount(shown); shown = undefined; document.body.innerHTML = ""; });

function show(tab: Tab = "home", imported = true) {
  studio = new Studio("p");
  if (imported) studio.snapshot = { ...sample, revision: "r1" };
  studio.place = { tab };
  shown = mount(DesignNav, { target: document.body, props: { studio } });
  flushSync();
}
const row = () => [...document.querySelectorAll<HTMLButtonElement>("button.top")];
const items = () => [...document.querySelectorAll<HTMLButtonElement>(".menu button")];
const text = (b: Element) => b.textContent!.trim();
const top = (name: string) => row().find(b => text(b) === name)!;
const press = async (key: string) => { document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); flushSync(); await tick(); };
const click = (b: HTMLElement) => { b.click(); flushSync(); };

it("has a place for every tab, once", () => {
  expect(GROUPS.flatMap(g => g.tabs).sort()).toEqual(TABS.map(([t]) => t).sort());
});
it("shows five places, and the others in two menus", () => {
  show();
  expect(row().map(text)).toEqual(["Overview", "Plan", "Game", "Visuals", "History"]);
  expect(top("Overview").getAttribute("aria-current")).toBe("page");
  click(top("Game"));
  expect(items().map(text)).toEqual(["Pages", "Encyclopedia", "Progression", "Economy", "Quests"]);
  click(top("History"));
  expect(items().map(text)).toEqual(["Decisions", "Delivery"]);
  click(top("History"));
  expect(items()).toEqual([]);
});
it("goes to a place in a menu, says where it is and keeps the focus", () => {
  show();
  click(top("Game"));
  click(items()[3]);
  expect(studio.place.tab).toBe("economy");
  expect(items()).toEqual([]);
  const game = row()[2];
  expect(text(game)).toMatch(/^Game\s*Economy$/);
  expect(game.getAttribute("aria-current")).toBe("true");
  expect(document.activeElement).toBe(game);
  click(game);
  expect(items().filter(b => b.getAttribute("aria-current") === "page").map(text)).toEqual(["Economy"]);
});
it("shows only the plan before a folder is imported", () => {
  show("economy", false);
  expect(row().map(text)).toEqual(["Overview", "Plan"]);
  expect(top("Overview").getAttribute("aria-current")).toBe("page");
});
it("works with the arrow keys and Escape", async () => {
  show("quests");
  row()[0].focus();
  await press("ArrowLeft");
  expect(text(document.activeElement!)).toBe("History");
  await press("ArrowRight");
  await press("ArrowRight");
  await press("ArrowRight");
  await press("ArrowDown");
  // The menu opens on the place that is shown.
  expect(text(document.activeElement!)).toBe("Quests");
  await press("ArrowDown");
  expect(text(document.activeElement!)).toBe("Pages");
  await press("ArrowUp");
  expect(text(document.activeElement!)).toBe("Quests");
  expect(closeTopLayer(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }))).toBe(true);
  flushSync(); await tick();
  expect(items()).toEqual([]);
  expect(document.activeElement).toBe(row()[2]);
});
it("closes a menu when the pointer or the focus goes elsewhere", () => {
  show();
  const other = document.body.appendChild(document.createElement("button"));
  click(top("Game"));
  other.dispatchEvent(new Event("pointerdown", { bubbles: true })); flushSync();
  expect(items()).toEqual([]);
  click(top("Game"));
  other.focus(); flushSync();
  expect(items()).toEqual([]);
});
