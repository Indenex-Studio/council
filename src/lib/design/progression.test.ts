import { describe, expect, it } from "vitest";
import type { DesignRecord, Edge, RankRow, Snapshot } from "./types";
import { sample } from "./sample";
import { after, against, bands, before, buildIndex, chain, depths, gains, gradeForecast, ingredients, columnsTo, layout, matches, milestones, otherProfessions, readFilters, shares, stockQuality, treeLinks } from "./progression";

const source = { path: "t.json", revision: "t" };
const recipe = (id: string, more: Partial<DesignRecord> = {}): DesignRecord => ({ id, kind: "recipe", title: id, profession: "Baking", rank: 0, source, ...more });
const edge = (from: string, rel: Edge["rel"], to: string, basis: Edge["basis"] = "source"): Edge => ({ from, rel, to, basis });
const index = (records: DesignRecord[], edges: Edge[]) => buildIndex({ records, edges });
const ix = buildIndex(sample);
const row = (rank: number, more: Partial<RankRow> = {}): RankRow => ({ rank, title: "New", cap: rank, time: 1, fatigue: 1, steps: 1, bowls: 1, batch: 1, ...more });

describe("prerequisites", () => {
  it("follows ingredients to the recipes that make them, across professions", () => {
    expect(before(ix, "craft").map(l => l.from).sort()).toEqual(["r-cord", "r-handle"]);
    expect(after(ix, "r-coal").map(l => l.to).sort()).toEqual(["r-bar", "r-blade"]);
    const up = chain(ix, "r-iron-knife", true);
    expect([...up.steps.keys()].sort()).toEqual(["r-bar", "r-blade", "r-coal", "r-cord", "r-handle", "r-iron-knife"]);
    expect(otherProfessions(ix, "r-iron-knife").map(o => [o.name, o.recipes.map(r => r.id)])).toEqual([["Carving", ["r-handle"]], ["Weaving", ["r-cord"]]]);
  });
  it("uses stated requirements and keeps the least certain basis", () => {
    const x = index([recipe("a"), recipe("b"), recipe("c"), { id: "q", kind: "quest", title: "Q", source }, { id: "flour", kind: "material", title: "Flour", source }],
      [edge("b", "requires", "a"), edge("b", "teaches", "c"), edge("c", "requires", "q"), edge("a", "makes", "flour", "name"), edge("flour", "inputTo", "c")]);
    expect(before(x, "b")).toEqual([{ from: "a", to: "b", item: undefined, basis: "source" }]);
    expect(before(x, "c").map(l => [l.from, l.basis])).toEqual([["a", "name"], ["b", "source"]]);
    expect(x.conditions.get("c")).toEqual([{ id: "q", basis: "source" }]);
  });
  it("ends when recipes need each other or themselves", () => {
    const x = index([recipe("a"), recipe("b"), recipe("c"), recipe("d")], [
      edge("a", "makes", "ia"), edge("b", "makes", "ib"), edge("ia", "inputTo", "b"), edge("ib", "inputTo", "a"), edge("ib", "inputTo", "c"), edge("d", "makes", "id"), edge("id", "inputTo", "d"), edge("c", "requires", "c")]);
    expect(chain(x, "a", true).steps.size).toBe(2);
    expect(before(x, "d")).toEqual([]);
    const depth = depths(x, ["a", "b", "c", "d"]);
    expect(depth.size).toBe(4);
    expect(depth.get("d")).toBe(0);
    expect(depth.get("c")).toBeGreaterThan(depth.get("b")!);
  });
  it("puts a recipe after its longest way and says when a chain was cut", () => {
    expect(depths(ix, ["r-coal", "r-bar", "r-blade", "r-iron-knife"]).get("r-iron-knife")).toBe(3);
    expect(depths(ix, ["r-coal", "r-blade"]).get("r-blade")).toBe(1);
    expect(chain(ix, "r-iron-knife", true, 2).cut).toBe(true);
    expect(chain(ix, "r-iron-knife", true).cut).toBe(false);
  });
  it("keeps a part next to what it is needed for", () => {
    const up = chain(ix, "r-iron-knife", true);
    expect(Object.fromEntries(columnsTo(ix, "r-iron-knife", [...up.steps.keys()], up.links))).toEqual({ "r-iron-knife": 3, "r-blade": 2, "r-handle": 2, "r-bar": 1, "r-cord": 1, "r-coal": 0 });
    const x = index([recipe("a"), recipe("b")], [edge("a", "requires", "b"), edge("b", "requires", "a")]), round = chain(x, "a", true);
    expect([...columnsTo(x, "a", ["a", "b"], round.links).values()].every(Number.isFinite)).toBe(true);
  });
  it("lists every way to an ingredient, and those without any", () => {
    const parts = ingredients(ix, "craft");
    expect(parts.map(p => [p.name, p.count, p.makers.map(m => m.from), p.drops.map(d => d.from)])).toEqual([["Briar fang", 1, [], ["beast"]], ["Wrapped ash handle", 1, ["r-handle"], []], ["Reed cord", 2, ["r-cord"], []]]);
    expect(parts[0].share).toBeCloseTo(4 / 6);
  });
  it("takes a profession from the edge that teaches it, and keeps recipes without one", () => {
    const x = index([recipe("a", { profession: undefined }), recipe("b", { profession: undefined }), { id: "p", kind: "profession", title: "Milling", source }], [edge("p", "teaches", "a")]);
    expect(x.professions.map(p => [p.name, p.id, p.recipes.map(r => r.id)])).toEqual([["Milling", "p", ["a"]], ["", undefined, ["b"]]]);
  });
});

describe("ranks", () => {
  const ranks = [row(0), row(1, { bowls: 2 }), row(2, { title: "Good", bowls: 2 }), row(3, { title: "Good", bowls: 2, batch: 5 })];
  it("makes bands from titles, or from twenty ranks each", () => {
    expect(bands([...ranks].reverse(), [])).toEqual([{ title: "New", from: 0, to: 1 }, { title: "Good", from: 2, to: 3 }]);
    expect(bands([], [recipe("a", { rank: 45 }), recipe("b"), recipe("c", { rank: undefined })])).toEqual([{ title: "", from: 0, to: 19 }, { title: "", from: 40, to: 59 }]);
  });
  it("finds milestones, also without rank values", () => {
    const list = milestones(ranks, [recipe("a"), recipe("b", { rank: 2 }), recipe("c", { rank: undefined })]);
    expect(list.map(m => [m.rank, m.changes, m.recipes.map(r => r.id)])).toEqual([[0, [], ["a"]], [1, ["Rounds: 1 to 2"], []], [2, ["Title: Good"], ["b"]], [3, ["Batch: 1 to 5"], []]]);
    expect(milestones([], [recipe("b", { rank: 7 })]).map(m => m.rank)).toEqual([7]);
  });
  it("says multipliers in words", () => {
    expect(against(0.8, "less", "more")).toBe("20% less");
    expect(against(1.1, "less", "more")).toBe("10% more");
    expect(against(1, "less", "more")).toBe("Same as a beginner");
    expect(against(NaN, "less", "more")).toBe("Not stated");
  });
  it("compares the first with the last gain", () => {
    const g = gains(sample.ranks, "cap")!;
    expect(g.first).toBeGreaterThan(g.last);
    expect(gains(ranks.slice(0, 2), "cap")).toBeNull();
  });
});

describe("quality", () => {
  it("shares weights only if all are known", () => {
    expect(shares([3, 1])).toEqual([0.75, 0.25]);
    expect(shares([3, undefined])).toEqual([undefined, undefined]);
    expect(shares([0, 0])).toEqual([undefined, undefined]);
  });
  it("averages by weight and never passes the limit of the rank", () => {
    expect(stockQuality([{ weight: 3, quality: 80 }, { weight: 1, quality: 40 }])).toBe(70);
    expect(stockQuality([{ weight: 0, quality: 80 }])).toBeNull();
    expect(gradeForecast(60, 80, 100, 50)).toEqual({ mixed: 90, value: 60, capped: true });
    expect(gradeForecast(60, 40, 20, 50)).toEqual({ mixed: 30, value: 30, capped: false });
  });
});

describe("tree", () => {
  it("collapses large groups but never hides what is kept", () => {
    const many = Array.from({ length: 20 }, (_, i) => recipe("r" + i, { station: "Oven" }));
    const x = index(many, []), list = x.recipes;
    const small = layout(x, list, []);
    expect(small.nodes).toHaveLength(5);
    expect(small.groups[0]).toMatchObject({ label: "Oven", count: 20, hidden: 15 });
    expect(layout(x, list, [], {}, new Set(["r19"])).nodes.map(n => n.record.id)).toContain("r19");
    expect(layout(x, list, [], { [small.groups[0].key]: 1 }).nodes).toHaveLength(20);
  });
  it("puts later ranks and later steps to the right", () => {
    const list = ix.recipes.filter(r => r.profession === "Smithing");
    const t = layout(ix, list, bands(sample.ranks, list)), x = (id: string) => t.nodes.find(n => n.record.id === id)!.x;
    expect(x("r-coal")).toBeLessThan(x("r-bar"));
    expect(x("r-bar")).toBeLessThan(x("r-blade"));
    expect(treeLinks(ix, t.nodes).map(l => `${l.from} ${l.to}`)).toContain("r-blade r-iron-knife");
    expect(t.bands.map(b => b.title)).toEqual(["Beginner"]);
  });
  it("searches titles, stations and ingredients", () => {
    expect(ix.recipes.filter(r => matches(r, "cord bench")).map(r => r.id).sort()).toEqual(["craft", "r-coat", "r-handle", "r-spear"]);
  });
  it("reads damaged filters without failing", () => {
    expect(readFilters({ professions: ["Carving", 3, "Gone"], q: 4, view: "x", rank: "9" }, ix)).toEqual({ professions: ["Carving"], q: "", view: "tree", rank: 0, compare: null });
    expect(readFilters(null, ix).professions).toEqual(["Smithing"]);
    expect(readFilters(null, index([], [])).professions).toEqual([]);
  });
});

it("stays quick with 5,000 recipes that share ingredients", () => {
  const records: DesignRecord[] = [], edges: Edge[] = [];
  for (let i = 0; i < 5000; i++) {
    records.push(recipe("r" + i, { title: "Recipe " + i, rank: i % 101, station: "Station " + i % 30, needs: [{ name: "Water", record: "water", count: 1, qualityWeight: 1 }, { name: "Part", record: "part" + (i - 1), count: 1, qualityWeight: 1 }] }));
    edges.push(edge("r" + i, "makes", i % 5 ? "part" + i : "water"));
  }
  const big: Pick<Snapshot, "records" | "edges"> = { records, edges };
  const start = performance.now();
  const x = buildIndex(big);
  const t = layout(x, x.recipes, bands(sample.ranks, x.recipes));
  treeLinks(x, t.nodes);
  chain(x, "r4999", true); chain(x, "r0", false);
  expect(performance.now() - start).toBeLessThan(1500);
  expect(t.nodes.length).toBeLessThan(2500);
});
