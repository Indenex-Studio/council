import { describe, expect, it } from "vitest";
import { sample } from "./sample";
import { AS_IS, makersOf, ordered, rawMaterials, trace, type World } from "./trace";
import type { DesignRecord, Edge } from "./types";

function world(records: DesignRecord[], edges: Edge[]): World {
  const group = (key: "from" | "to") => edges.reduce((m, e) => m.set(e[key], [...m.get(e[key]) ?? [], e]), new Map<string, Edge[]>());
  return { byId: new Map(records.map(r => [r.id, r])), out: group("from"), in: group("to") };
}
const source = { path: "x.json", revision: "1" };
const rec = (id: string, kind = "material", more: Partial<DesignRecord> = {}): DesignRecord => ({ id, kind, title: id, source, ...more });
const edge = (from: string, rel: Edge["rel"], to: string, more: Partial<Edge> = {}): Edge => ({ from, rel, to, basis: "source", ...more });
/** Recipes as [recipe, result, yield, ingredients]. */
function crafts(list: [string, string, number | undefined, Record<string, number>, Partial<DesignRecord>?][]) {
  const ids = new Set(list.flatMap(([, out, , needs]) => [out, ...Object.keys(needs)]));
  return world([...[...ids].map(id => rec(id)), ...list.map(([id, , y, needs, more]) => rec(id, "recipe", { yield: y, needs: Object.entries(needs).map(([record, count]) => ({ record, name: record, count })), ...more }))],
    list.flatMap(([id, out, , needs]) => [edge(id, "makes", out), ...Object.keys(needs).map(n => edge(n, "inputTo", id))]));
}
const game = world(sample.records, sample.edges);
const raw = (w: World, id: string, n = 1, picks = {}) => Object.fromEntries(rawMaterials(w, id, n, picks).raw.map(r => [r.key, r.count]));

describe("trace", () => {
  it("follows the fang from its monster to the quest, in columns", () => {
    const t = trace(game, "fang", { up: 3, down: 4 }), at = (id: string) => t.nodes.find(n => n.id === id)?.column;
    expect(["beast", "fang", "craft", "knife", "bleed"].map(at)).toEqual([0, 1, 2, 3, 4]);
    expect(at("carving")).toBe(3);
    expect(at("trial")).toBe(4);
    expect(at("pelt")).toBeUndefined(); // The fox drops it, but it isn't part of the fang's chain.
    expect(t.links.find(l => l.from === "beast")!.proven).toBe(true);
    expect(t.links.find(l => l.from === "fang")!.proven).toBe(false); // The recipe is only proposed.
  });
  it("keeps to the depth", () => {
    expect(trace(game, "fang", { up: 0, down: 1 }).nodes.map(n => n.id)).toEqual(["fang", "craft"]);
    expect(trace(game, "nothing").nodes).toEqual([]);
  });
  it("puts a record after everything that leads to it", () => {
    const w = world(["a", "b", "c", "d"].map(x => rec(x)), [edge("a", "refinesTo", "b"), edge("b", "refinesTo", "c"), edge("c", "refinesTo", "d"), edge("a", "refinesTo", "d")]);
    expect(trace(w, "a", { down: 3 }).nodes.map(n => n.column)).toEqual([0, 1, 2, 3]);
    expect(trace(w, "d", { up: 3 }).nodes.map(n => [n.id, n.column])).toEqual([["a", 0], ["b", 1], ["c", 2], ["d", 3]]);
  });
  it("ends in a circle and says which link closes it", () => {
    const w = world(["a", "b", "c"].map(x => rec(x)), [edge("a", "refinesTo", "b"), edge("b", "refinesTo", "c"), edge("c", "refinesTo", "a"), edge("a", "refinesTo", "a")]);
    const t = trace(w, "a", { up: 8, down: 8 });
    expect(t.nodes).toHaveLength(3);
    expect(t.links.filter(l => l.circle)).toHaveLength(1);
  });
  it("counts what it leaves out and links that lead nowhere", () => {
    const w = world([rec("a"), ...Array.from({ length: 50 }, (_, i) => rec("b" + i))], [...Array.from({ length: 50 }, (_, i) => edge("a", "inputTo", "b" + i)), edge("a", "inputTo", "gone")]);
    const t = trace(w, "a", { each: 10 });
    expect(t.nodes).toHaveLength(11);
    expect(t.more).toEqual([{ id: "a", direction: "down", count: 40 }]);
    expect(t.broken).toBe(1);
  });
  it("orders long chains without running out of stack", () => {
    expect(ordered("0", id => +id < 50_000 ? [String(+id + 1)] : []).order).toHaveLength(50_001);
  });
});

describe("raw materials", () => {
  it("adds up the sample's knife", () => {
    // 1 cord in the handle and 2 in the knife: 3 cords are 2 runs of 2, so 6 fibers.
    expect(raw(game, "knife")).toEqual({ fang: 1, ash: 1, fiber: 6 });
    expect(raw(game, "craft")).toEqual(raw(game, "knife"));
    expect(rawMaterials(game, "knife").steps.find(s => s.item === "cord")).toMatchObject({ runs: 2, made: 4, left: 1 });
  });
  it("shares whole runs between the places that need a part", () => {
    const w = crafts([["r1", "chair", 1, { nail: 3, leg: 1 }], ["r2", "leg", 1, { nail: 3 }], ["r3", "nail", 6, { iron: 1 }]]);
    expect(raw(w, "chair")).toEqual({ iron: 1 });
    expect(raw(w, "chair", 3)).toEqual({ iron: 3 });
  });
  it("stops at circles and says what has to be there first", () => {
    const w = crafts([["r1", "a", 1, { b: 2 }], ["r2", "b", 1, { a: 1, ore: 1 }]]);
    const plan = rawMaterials(w, "a");
    expect(plan.raw.find(r => r.key === "a")).toMatchObject({ why: "loop", count: 2 });
    expect(plan.raw.find(r => r.key === "ore")).toMatchObject({ why: "source", count: 2 });
  });
  it("prefers what is in the game and lets the reader choose", () => {
    const w = crafts([["mend", "coat", 1, { coat: 1 }, { state: "released", rank: 0 }], ["idea", "coat", 1, { silk: 1 }, { state: "proposal", rank: 0 }], ["high", "coat", 1, { fur: 2 }, { state: "implemented", rank: 9 }], ["low", "coat", 1, { wool: 4 }, { state: "implemented", rank: 2 }]]);
    expect(makersOf(w, "coat").map(e => e.from)).toEqual(["low", "high", "idea", "mend"]);
    expect(rawMaterials(w, "coat").choices).toEqual([{ item: "coat", chosen: "low", options: ["low", "high", "idea", "mend"] }]);
    expect(raw(w, "coat", 1, { coat: "high" })).toEqual({ fur: 2 });
    expect(rawMaterials(w, "coat", 1, { coat: AS_IS }).raw).toMatchObject([{ key: "coat", why: "chosen", count: 1 }]);
    expect(raw(w, "idea")).toEqual({ silk: 1 }); // An open recipe stands for itself.
  });
  it("never fills in what isn't stated", () => {
    const w = crafts([["r1", "pie", undefined, { flour: 2 }]]);
    w.byId.get("r1")!.needs!.push({ name: "Salt", count: 1 }, { name: "Egg", count: undefined as unknown as number });
    const plan = rawMaterials(w, "pie");
    expect(plan.steps[0].yieldKnown).toBe(false);
    expect(plan.raw.find(r => r.name === "Salt")).toMatchObject({ why: "unlinked", count: 1, atLeast: false });
    expect(plan.raw.find(r => r.name === "Egg")).toMatchObject({ count: 0, atLeast: true });
    const bare = world([rec("cup"), rec("r", "recipe")], [edge("r", "makes", "cup")]);
    expect(rawMaterials(bare, "cup").raw).toMatchObject([{ key: "cup", why: "unstated" }]);
  });
  it("caps absurd amounts instead of losing count", () => {
    const w = crafts(Array.from({ length: 80 }, (_, i) => ["r" + i, "x" + i, 1, { ["x" + (i + 1)]: 9 }] as [string, string, number, Record<string, number>]));
    expect(rawMaterials(w, "x0").raw[0]).toMatchObject({ count: Number.MAX_SAFE_INTEGER, atLeast: true });
  });
});
