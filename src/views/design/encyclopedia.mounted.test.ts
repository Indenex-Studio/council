// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import type { Project } from "../../lib/api.svelte";
import { sample } from "../../lib/design/sample";
import { Studio } from "../../lib/design/studio.svelte";
import type { DesignRecord, Snapshot } from "../../lib/design/types";
import Encyclopedia from "./Encyclopedia.svelte";

vi.mock("../../lib/design/media", () => ({ mediaUrl: async () => "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'/>" }));

// jsdom has no layout to observe.
vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
const target = document.createElement("main");
let studio: Studio, mounted: ReturnType<typeof mount>;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
const start = async (snapshot: Snapshot = sample) => {
  studio = new Studio("p");
  studio.snapshot = snapshot;
  studio.place = { tab: "encyclopedia" };
  mounted = mount(Encyclopedia, { target, props: { studio, project: { id: "p", name: "Print" } as Project } });
  await settle();
};
const click = async (text: string, within = "") => {
  const b = [...target.querySelectorAll<HTMLButtonElement>(within + " button")].find(x => (x.getAttribute("aria-label") ?? x.textContent!).trim().startsWith(text));
  if (!b) throw Error(`No button “${text}” in: ${target.textContent}`);
  b.click();
  await settle();
};
const type = async (text: string) => {
  const input = target.querySelector<HTMLInputElement>('[aria-label="Search the encyclopedia"]')!;
  input.value = text;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
};
const area = (name: string) => target.querySelector(`[aria-label="${name}"]`)!.textContent!;
beforeEach(() => { localStorage.clear(); document.body.append(target); });
afterEach(() => { void unmount(mounted); target.remove(); });

it("tells the story of the fang", async () => {
  await start();
  await type("fang");
  await click("Briar fang", ".list");
  expect(area("Obtained from")).toMatch(/Rare drops\s*Briar fox/);
  expect(area("Used in")).toContain("no recipe in the game");
  expect(area("Other possible uses")).toContain("Bind a fang knife");
  expect(area("What is missing")).toContain("Drop chance");

  await click("Trace", ".parts");
  await click("Bind a fang knife", ".canvas");
  expect(studio.place).toMatchObject({ subject: "craft", anchor: "trace" });
  await click("List", ".switch");
  expect(area("What leads to it")).toContain("Briar fox");

  await click("Compare", ".parts");
  expect(area("Comparison")).toContain("Fit an iron knife");
  expect(area("Comparison")).toMatch(/Rank\s*8\s*16\s*Different/);
  expect(area("What the proposal needs")).toContain("Dropped by Briar fox.");

  await click("Raw materials", ".parts");
  expect(area("Raw materials")).toMatch(/6\s*Reed fiber/);

  await click("About", ".parts");
  expect(area("Recipe")).toContain("Quality weight");
  await click("Open the picture “Fang knife, first sketch”");
  expect(studio.place).toMatchObject({ tab: "visuals", subject: "m-knife-a" });
});

it("remembers filters and browses what is missing", async () => {
  await start();
  await click("Missing evidence");
  await click("Weight", ".gaps");
  expect(target.querySelectorAll('[role="listitem"]')).toHaveLength(2);
  await unmount(mounted);
  await start();
  expect(target.querySelectorAll('[role="listitem"]')).toHaveLength(2);
});

it("says so when there is nothing, or the record is gone", async () => {
  await start({ ...sample, records: [], edges: [] });
  expect(target.textContent).toContain("no items, recipes or creatures yet");
  studio.snapshot = sample;
  studio.go({ tab: "encyclopedia", subject: "old-id" });
  await settle();
  expect(target.textContent).toContain("no record “old-id”");
});

it("draws a few rows of 5,000, and shows imported text as text", async () => {
  const records: DesignRecord[] = Array.from({ length: 5000 }, (_, i) => ({ id: "x" + i, kind: "material", title: `<img src=x onerror=alert(1)> ${i}`, source: sample.records[0].source }));
  await start({ ...sample, records, edges: [], media: [] });
  expect(target.textContent).toContain("5,000 records");
  expect(target.querySelectorAll('[role="listitem"]').length).toBeLessThan(40);
  expect(target.querySelector("img")).toBeNull();
});
