// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import type { Project } from "../../lib/api.svelte";
import { sample } from "../../lib/design/sample";
import { Studio } from "../../lib/design/studio.svelte";
import type { Entry, Snapshot } from "../../lib/design/types";
import Progression from "./Progression.svelte";

const target = document.createElement("main");
let studio: Studio, mounted: ReturnType<typeof mount>;
const settle = async () => { for (let i = 0; i < 4; i++) { await new Promise(done => setTimeout(done)); flushSync(); } };
const buttons = () => [...target.querySelectorAll<HTMLButtonElement>("button")];
const button = (text: string) => buttons().find(b => (b.getAttribute("aria-label") ?? b.textContent!).trim().startsWith(text))!;
const open = async (snapshot: Partial<Snapshot> = {}) => {
  studio = new Studio("p");
  studio.snapshot = { ...sample, ...snapshot };
  mounted = mount(Progression, { target, props: { studio, project: { id: "p", name: "Print" } as Project } });
  await settle();
};
beforeEach(() => { localStorage.clear(); document.body.append(target); });
afterEach(async () => { await unmount(mounted); target.remove(); });

it("shows a recipe with its chain, tool, station and the other professions", async () => {
  await open();
  button("Carving").click();
  await settle();
  button("Bind a fang knife").click();
  await settle();
  const card = target.querySelector("[aria-label='Chosen recipe']")!.textContent!;
  for (const text of ["Carving, rank 8", "Knife", "Bench", "is only the minimum", "Work from other professions", "Weaving", "Dropped by Briar fox (rare)", "Missing: Grade range"]) expect(card).toContain(text);
  expect(target.querySelector("[data-id='r-handle']")!.classList).toContain("lit");
  expect(target.querySelector("[data-id='r-spear']")!.classList).toContain("quiet");
  expect(studio.place).toMatchObject({ tab: "progression", subject: "craft" });
  expect(target.textContent).toContain("The files don't say how materials and work combine");
});

it("combines professions, searches, lists and remembers", async () => {
  await open();
  button("Carving").click(); await settle();
  button("Weaving").dispatchEvent(new MouseEvent("click", { bubbles: true, ctrlKey: true })); await settle();
  expect(target.textContent).toContain("4 recipes in Carving and Weaving");
  button("List").click(); await settle();
  const search = target.querySelector<HTMLInputElement>("input[type=search]")!;
  search.value = "tusk"; search.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  expect(target.querySelectorAll(".list li")).toHaveLength(1);
  expect(new Studio("p").recall("progression", {})).toMatchObject({ professions: ["Carving", "Weaving"], q: "tusk", view: "list" });
});

it("moves through ranks and compares two", async () => {
  await open();
  const slider = target.querySelector<HTMLInputElement>("#rank-slider")!;
  slider.value = "50"; slider.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  const table = () => target.querySelector(".side")!.textContent!;
  expect(table()).toContain("25% less");
  expect(table()).toContain("Rank 51");
  expect(table()).toContain("Rank 60Next milestone");
  const compare = target.querySelector<HTMLInputElement>("#rank-compare")!;
  compare.value = "100"; compare.dispatchEvent(new Event("change", { bubbles: true })); await settle();
  expect(table()).toContain("Rank 100To compare");
  const chart = target.querySelector<HTMLElement>("[role=slider][aria-label^='Time']")!;
  chart.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true })); await settle();
  expect(chart.getAttribute("aria-valuetext")).toBe("Rank 100. time 50%, effort 60%");
});

it("saves and applies a preset", async () => {
  await open();
  const save = vi.spyOn(studio, "save").mockImplementation(async (kind, subject, data) => {
    const e = { id: "x", kind, subject, revision: "", data, by: "You", created_at: 1, updated_at: 1 } as Entry;
    studio.state = { ...studio.state, entries: [e] };
    return e as never;
  });
  button("Weaving").click(); await settle();
  button("Save as preset").click(); await settle();
  const name = target.querySelector<HTMLInputElement>("[aria-label='Name of the preset']")!;
  name.value = "Cloth"; name.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  target.querySelector("form")!.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true })); await settle();
  expect(save.mock.calls[0].slice(0, 3)).toEqual(["preset", null, { name: "Cloth", tool: "progression", version: 1, value: { professions: ["Weaving"], q: "", view: "tree", rank: 0, compare: null } }]);
  button("Tanning").click(); await settle();
  const select = target.querySelector<HTMLSelectElement>("[aria-label='Saved presets']")!;
  select.value = "x"; select.dispatchEvent(new Event("change", { bubbles: true })); await settle();
  expect(target.textContent).toContain("1 recipe in Weaving");

  const remove = vi.spyOn(studio, "remove").mockResolvedValue();
  const answer = async (name: string) => { [...document.querySelectorAll<HTMLButtonElement>("dialog.ask button")].find(b => b.textContent === name)!.click(); await settle(); };
  button("Delete preset").click(); await settle();
  expect(document.querySelector("dialog.ask")!.textContent).toContain("Cloth");
  await answer("Cancel");
  expect(remove).not.toHaveBeenCalled();
  button("Delete preset").click(); await settle();
  await answer("Delete");
  expect(remove).toHaveBeenCalledExactlyOnceWith("x");
});

it("says what is missing", async () => {
  await open({ ranks: [] });
  expect(target.textContent).toContain("no rank values");
  await unmount(mounted);
  await open({ records: [], edges: [], ranks: [] });
  expect(target.textContent).toContain("have no recipes that belong to a profession");
});
