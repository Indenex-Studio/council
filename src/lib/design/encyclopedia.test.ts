import { describe, expect, it } from "vitest";
import { buildIndex, compare, counterparts, dropGroup, facet, gaps, missingGroups, NO_FILTERS, search, sections, support, windowOf, type Filters } from "./encyclopedia";
import { sample } from "./sample";
import { rawMaterials, trace, type World } from "./trace";
import type { DesignRecord, Edge } from "./types";

function world(records: DesignRecord[], edges: Edge[]): World {
  const out = new Map<string, Edge[]>(), into = new Map<string, Edge[]>();
  for (const e of edges) for (const [m, k] of [[out, e.from], [into, e.to]] as const) { const l = m.get(k); if (l) l.push(e); else m.set(k, [e]); }
  return { byId: new Map(records.map(r => [r.id, r])), out, in: into };
}
const game = world(sample.records, sample.edges), index = buildIndex(game, sample.records);
const find = (f: Partial<Filters>) => search(index, { ...NO_FILTERS, ...f }).map(r => r.record.id);
const record = (id: string) => game.byId.get(id)!;
const groups = (id: string, key: string) => Object.fromEntries((sections(game, record(id)).find(s => s.key === key)?.groups ?? []).map(g => [g.title, g.items.map(i => i.id)]));

describe("index", () => {
  it("finds by words anywhere, names first", () => {
    expect(find({ text: "fang" }).slice(0, 3)).toEqual(["knife", "craft", "fang"]);
    expect(find({ text: "BRIAR fang" })[0]).toBe("fang");
    expect(find({ text: "zebra" })).toEqual([]);
  });
  it("filters and sorts", () => {
    expect(find({ profession: "Carving", from: 5, to: 10 })).toEqual(["craft"]);
    expect(find({ station: "Kiln" })).toEqual(["r-coal"]);
    expect(find({ kind: "recipe", sort: "rank" }).at(-1)).toBe("r-coat");
    expect(find({ kind: "material", state: "unstated" })).toContain("fang");
    expect(find({ gap: "Weight" }).sort()).toEqual(["fang", "knife"]);
    expect(find({ missing: "with" }).length + find({ missing: "without" }).length).toBe(sample.records.length);
    expect(facet(index, "profession")).toContainEqual(["Carving", 3]);
    expect(missingGroups(index)[0]).toEqual(["Weight", 2]);
  });
  it("notices what the links leave open", () => {
    const lone = world([{ ...record("ore"), location: undefined }, { ...record("r-bar"), needs: undefined, yield: undefined }], []);
    expect(gaps(lone, lone.byId.get("ore")!)).toEqual(["Where it comes from", "What it is used for"]);
    expect(gaps(lone, lone.byId.get("r-bar")!)).toEqual(["Its ingredients", "What it makes", "How many one run makes"]);
  });
  it("draws only the rows near the screen", () => {
    expect(windowOf(5000, 1, 72, 200, 800)).toMatchObject({ start: 0, size: 360_000 });
    const far = windowOf(5000, 1, 72, -72_000, 720);
    expect([far.start, far.end]).toEqual([994, 1016]);
    expect(windowOf(3, 4, 246, -9999, 800).end).toBe(3);
    expect(windowOf(0, 1, 72, 0, 800)).toEqual({ start: 0, end: 0, offset: 0, size: 0 });
  });
});

describe("a record's relations", () => {
  it("keeps proposals and name matches out of the facts", () => {
    expect(groups("fang", "obtained")).toEqual({ "Rare drops": ["beast"] });
    expect(groups("fang", "used")).toEqual({});
    expect(sections(game, record("fang")).find(s => s.key === "used")!.empty).toMatch(/no recipe in the game/);
    expect(groups("fang", "possible")).toEqual({ Proposed: ["craft"] });
    expect(groups("dust", "possible")).toEqual({ "Not confirmed": ["bleed"] });
  });
  it("separates rare from common drops", () => {
    expect(groups("beast", "drops")).toEqual({ "Rare drops": ["fang"], "Common drops": ["pelt"] });
    expect(dropGroup({ from: "a", to: "b", rel: "drops", basis: "source" })).toBe("Drops, how often isn't stated");
  });
});

describe("compare", () => {
  const row = (label: string) => compare(game, ["craft", "r-iron-knife"]).find(r => r.label === label)!;
  it("suggests an existing recipe for the proposal", () => {
    const [first] = counterparts(game, "craft");
    expect(first.id).toBe("r-iron-knife");
    expect(first.why).toBe("Also makes a weapon, shares Wrapped ash handle");
  });
  it("says what is the same, different and unknown", () => {
    expect(row("Station").verdict).toBe("same");
    expect(row("Rank")).toMatchObject({ verdict: "different", note: "8 ranks lower" });
    expect(row("Tool")).toMatchObject({ verdict: "unknown", cells: [{ text: "Knife" }, { text: "Not known" }] });
    expect(row("Wrapped ash handle").verdict).toBe("same");
    expect(row("Briar fang").cells.map(c => c.text)).toEqual(["1, quality weight 4", "Not used"]);
    expect(compare(game, ["knife", "iron-knife"]).find(r => r.label === "Damage")!.cells.map(c => c.text)).toEqual(["Not known", "7"]);
  });
  it("doesn't call an unstated ingredient list empty", () => {
    const w = world([record("craft"), { ...record("r-iron-knife"), needs: undefined }], []);
    expect(compare(w, ["craft", "r-iron-knife"]).find(r => r.label === "Briar fang")).toMatchObject({ verdict: "unknown" });
  });
  it("checks what a proposal needs against the game", () => {
    const status = (w: World) => Object.fromEntries(support(w, "craft").map(s => [s.label, s.status]));
    expect(status(game)).toMatchObject({ "Briar fang": "yes", "Reed cord": "yes", "Ash branch": "unsure", "Station: Bench": "yes" });
    const without = world(sample.records.filter(r => r.id !== "beast").map(r => r.id === "r-cord" ? { ...r, state: "proposal" as const } : r), sample.edges);
    expect(status(without)).toMatchObject({ "Briar fang": "no", "Reed cord": "no" });
  });
});

it("stays quick with 5,000 records", () => {
  const n = 5000, source = { path: "x.json", revision: "1" };
  const records: DesignRecord[] = Array.from({ length: n }, (_, i) => i % 2
    ? { id: "r" + i, kind: "recipe", title: "Make thing " + i, profession: "P" + i % 9, rank: i % 100, yield: 1 + i % 4, needs: [1, 3, 7].map(d => ({ record: "t" + Math.max(0, i - 1 - d * 2), name: "Thing", count: d })), state: "implemented", source }
    : { id: "t" + i, kind: "material", title: "Thing " + i, source });
  const edges: Edge[] = records.flatMap(r => r.kind === "recipe" ? [{ from: r.id, rel: "makes" as const, to: "t" + (+r.id.slice(1) - 1), basis: "source" as const }, ...r.needs!.map(x => ({ from: x.record!, rel: "inputTo" as const, to: r.id, basis: "source" as const }))] : []);
  const w = world(records, edges);
  const time = (f: () => unknown) => { const t = performance.now(); f(); return performance.now() - t; };
  const took = {
    index: time(() => buildIndex(w, records)), trace: time(() => trace(w, "t2500", { up: 8, down: 8 })),
    raw: time(() => rawMaterials(w, "t4998")), similar: time(() => counterparts(w, "r2501")), support: time(() => support(w, "r2501")),
  };
  const rows = buildIndex(w, records), typing = time(() => search(rows, { ...NO_FILTERS, text: "thing 49" }));
  // Wide margins: a slow machine must pass, something quadratic must not.
  expect(typing).toBeLessThan(150);
  for (const [name, ms] of Object.entries(took)) expect(ms, name).toBeLessThan(1000);
});
