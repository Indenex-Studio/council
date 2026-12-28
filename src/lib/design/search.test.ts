import { expect, it } from "vitest";
import { buildIndex, fold, indexEntries, mark, plain, search, sections } from "./search";
import { sample } from "./sample";
import type { Entry, Snapshot } from "./types";

const index = buildIndex(sample);
const find = (q: string) => search([index], q);

it("puts an exact title or ID first", () => {
  expect(find("fang knife")[0].hits[0]).toMatchObject({ open: "knife", title: "Fang knife" });
  expect(find("r-bar")[0].hits[0].open).toBe("r-bar");
  expect(find("  BRIAR   fang ")[0].hits[0].open).toBe("fang");
});
it("opens a page at the heading that holds the words, with the text around them", () => {
  const hit = find("sells in every town").find(g => g.group === "page")!.hits[0];
  expect(hit).toMatchObject({ open: "using-fangs", anchor: "trade-it", title: "Trade it", detail: "What a fang is for" });
  expect(hit.snippet!.filter(p => p.match).map(p => p.text)).toEqual(["sells", "in", "every", "town"]);
  expect(find("reward").find(g => g.group === "page")!.hits[0]).toMatchObject({ open: "orchard", anchor: "reward" });
});
it("finds pictures, quests and decisions, needs every word, and says how many there are", () => {
  expect(find("simpler handle").map(g => g.group)).toContain("media");
  expect(find("sluice rope")[0]).toMatchObject({ group: "quest" });
  expect(find("carved grip")[0]).toMatchObject({ group: "decision" });
  expect(find("fang nowhere")).toEqual([]);
  expect(find("   ")).toEqual([]);
  const many = search([index], "e", 2).find(g => g.group === "record")!;
  expect(many.hits).toHaveLength(2);
  expect(many.total).toBeGreaterThan(20);
});
it("finds notes by what they say", () => {
  const note = { id: "n", kind: "note", subject: "fang", revision: "r", data: { text: "Ask Émile about the café" }, by: "You", created_at: 1, updated_at: 1 } as Entry;
  const hit = search([index, indexEntries([note], id => id)], "emile cafe")[0];
  expect(hit.group).toBe("note");
  expect(hit.hits[0].snippet!.filter(p => p.match).map(p => p.text)).toEqual(["Émile", "café"]);
});
it("keeps positions when folding", () => {
  expect(fold("ÉİŐß").length).toBe(4);
  expect(mark("Alpha beta", ["bet", "beta"])).toEqual([{ text: "Alpha ", match: false }, { text: "beta", match: true }]);
});
it("doesn't take a # line in a code block for a heading", () => {
  const md = "# A\n\nx\n\n```\n# B\n```\n\n## B\n\ny";
  expect(sections(md, [{ id: "a", level: 1, title: "A" }, { id: "b", level: 2, title: "B" }]).map(s => [s.id, s.text])).toEqual([["a", "x B"], ["b", "y"]]);
  expect(plain("| a | b |\n|---|---|\n| **c** | [d](e.md) |")).toBe("a b c d");
});
it("stays quick with 5,000 records and 300 KB of pages", () => {
  const text = "The mill wheel turns while the miller counts sacks of barley by the door. ".repeat(40);
  const big: Snapshot = { ...sample,
    records: Array.from({ length: 5000 }, (_, i) => ({ id: "x" + i, kind: "material", title: `Sample material ${i}`, summary: "Found in the reeds near the low fen.", source: { path: "data/a.json", revision: "r" } })),
    pages: Array.from({ length: 100 }, (_, i) => ({ id: "p" + i, title: "Page " + i, path: `p${i}.md`, headings: [{ id: "h", level: 2, title: "Part" }], markdown: `## Part\n\n${text}${i}` })) };
  const idx = buildIndex(big);
  search([idx], "warm up");
  const times = ["reeds", "barley door", "material 49", "e", "zzz"].map(q => { const t = performance.now(); search([idx], q); return performance.now() - t; }).sort((a, b) => a - b);
  expect(times[2]).toBeLessThan(30);
});
