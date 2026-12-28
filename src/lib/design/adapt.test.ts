import { beforeEach, describe, expect, it, vi } from "vitest";
import type { StoredFile } from "./types";

const files = vi.hoisted(() => ({ map: new Map<string, string>(), broken: new Set<string>(), inTauri: true, calls: 0 }));
vi.mock("../api.svelte", () => ({
  get inTauri() { return files.inTauri; },
  api: {
    designFiles: async () => [...files.map].map(([path, text]) => stored(path, text)),
    designTexts: async (_p: string, _r: string, paths: string[]) => {
      files.calls++;
      if (paths.some(p => files.broken.has(p))) throw "Damaged file";
      return paths.map(p => files.map.get(p));
    },
  },
}));
import { assemble, buildSnapshot, headings, slug } from "./adapt";
import { date, resolvePath } from "./adapt/check";
import { Mentions } from "./adapt/markdown";
import { index } from "./quests";

const KINDS: Record<string, StoredFile["kind"]> = { json: "json", csv: "csv", md: "markdown", webp: "image", webm: "video" };
const stored = (path: string, text = ""): StoredFile => ({ path, bytes: text.length, sha256: "a".repeat(64), kind: KINDS[path.split(".").pop()!] });
/** Objects become JSON. */
const build = (input: Record<string, unknown>) => {
  const texts = new Map(Object.entries(input).map(([p, v]) => [p, typeof v === "string" ? v : JSON.stringify(v)]));
  return assemble([...texts].map(([p, t]) => stored(p, t)), texts, "rev-1", "Test import");
};
const records = (more: object) => ({ schema: 1, project: "Reedmere", revision: "v3", records: [], ...more });
const process = (id: string, name: string, needs: unknown[], result: string, more: object = {}) => ({ id, name, skill: "Weaving", rank: 2, game: "None", tool: "Needle", station: "WideLoom", needs, result, qty: 1, deep: false, fire: false, ...more });
const reasons = (s: { problems: { path: string; reason: string }[] }) => s.problems.map(p => p.reason).join("\n");

describe("records", () => {
  it("reads the simple form with links as triples", () => {
    const s = build({ "game.json": records({
      records: [{ id: "eel", kind: "monster", title: "Glass eel" }, { id: "scale", kind: "material", title: "Eel scale", rarity: "rare", state: "implemented" }, { id: "trial", kind: "quest", title: "The weir", state: "playtest" }],
      edges: [["eel", "drops", "scale"]],
      decisions: [{ id: "d1", record: "scale", revision: "v2", scope: "concept", state: "revise", note: "Make it thinner." }],
      delivery: [{ record: "trial", merged: true, released: null }],
    }) });
    expect(s).toMatchObject({ project: "Reedmere", revision: "rev-1", label: "Test import", problems: [] });
    expect(s.records.map(r => r.id)).toEqual(["eel", "scale", "trial"]);
    expect(s.records[1]).toMatchObject({ rarity: "rare", state: "implemented", source: { path: "game.json", anchor: "scale", revision: "v3" } });
    expect(s.edges).toEqual([{ from: "eel", rel: "drops", to: "scale", basis: "source", source: { path: "game.json", revision: "v3" } }]);
    expect(s.decisions).toEqual([{ id: "d1", record: "scale", revision: "v2", scope: "concept", verdict: "revise", reason: "Make it thinner." }]);
  });
  it("never turns a merge into a release", () => {
    const trial = { id: "trial", kind: "quest", title: "The weir", state: "implemented" };
    const s = build({ "game.json": records({ records: [trial], delivery: [{ record: "trial", url: "https://github.com/example/reedmere/pull/4", merged: true }] }) });
    expect(s.records[0].state).toBe("implemented");
    expect(s.records[0].facts).toMatchObject([{ label: "Delivery", value: "Merged. No release stated" }]);
    expect(s.delivery).toEqual([{ record: "trial", url: "https://github.com/example/reedmere/pull/4", note: "Merged. No release stated" }]);
  });
  it("keeps richer fields, turns unknown ones into facts and null into a known gap", () => {
    const s = build({ "game.json": records({
      records: [{ id: "hook", kind: "Weapon", title: "Bone hook", weight: 2.5, dropChance: null, needs: [{ name: "Eel scale", record: "scale", count: 2, qualityWeight: 3 }], facts: [{ label: "Reach", value: 4, basis: "hypothesis" }], profession: "Weaving", odd: { deep: 1 } }, { id: "scale", kind: "material", title: "Eel scale" }],
      edges: [{ from: "scale", rel: "relatedTo", to: "hook", basis: "name", note: "Same shape", count: 1, chance: 0.2 }],
      ranks: [{ rank: 0, title: "New", cap: 30, time: 1, fatigue: 1, steps: 1, bowls: 1, batch: 1 }, { rank: 1, cap: 300 }],
    }) });
    const hook = s.records.find(r => r.id === "hook")!;
    expect(hook).toMatchObject({ kind: "weapon", missing: ["Drop chance"], needs: [{ name: "Eel scale", record: "scale", count: 2, qualityWeight: 3 }] });
    expect(hook.facts!.map(f => [f.label, f.value, f.basis])).toEqual([["Reach", "4", "hypothesis"], ["Weight", "2.5", "source"]]);
    expect(s.edges).toContainEqual(expect.objectContaining({ from: "scale", rel: "inputTo", to: "hook", basis: "source", count: 2 }));
    expect(s.edges).toContainEqual(expect.objectContaining({ rel: "relatedTo", basis: "name", note: "Same shape · Chance: 0.2" }));
    expect(s.records.find(r => r.kind === "profession")?.title).toBe("Weaving");
    expect(s.ranks).toHaveLength(1);
    expect(reasons(s)).toMatch(/Fields that Council can't read.*hook\.odd[\s\S]*Ranks with missing/);
  });
  it("keeps the first of two equal IDs, across files too, and says so", () => {
    const s = build({ "a.json": records({ records: [{ id: "x", kind: "item", title: "First" }] }), "b.json": records({ records: [{ id: "x", kind: "item", title: "Second" }] }) });
    expect(s.records.map(r => r.title)).toEqual(["First"]);
    expect(s.problems).toEqual([{ path: "b.json", reason: "IDs that are used twice. The first record was kept: x." }]);
  });
  it("drops links to nowhere, keeps circles, and joins links across files", () => {
    const s = build({
      "a.json": records({ records: [{ id: "a", kind: "item", title: "Aaa" }], edges: [["a", "refinesTo", "b"], ["b", "refinesTo", "a"], ["a", "makes", "ghost"], ["a", "eats", "b"], "junk"] }),
      "b.json": records({ records: [{ id: "b", kind: "item", title: "Bbb" }] }),
    });
    expect(s.edges.map(e => e.from + e.to)).toEqual(["ab", "ba"]);
    expect(reasons(s)).toContain("a makes ghost");
    expect(reasons(s)).toContain("a eats b");
  });
  it("leaves out records of another project than the catalog's", () => {
    const s = build({
      "catalog.json": { schema: 1, project: "Reedmere", snapshot: "2026-05-04", sources: { game: "ab".repeat(20), "__proto__x": 4 }, files: [] },
      "example.json": { ...records({ records: [{ id: "x", kind: "item", title: "Invented" }] }), project: "demo" }, "game.json": records({ records: [{ id: "y", kind: "item", title: "Real" }] }),
    });
    expect(s).toMatchObject({ project: "Reedmere", date: "2026-05-04", commits: { game: "ab".repeat(20) } });
    expect(s.records.map(r => [r.id, r.source.commit])).toEqual([["y", "ab".repeat(20)]]);
    expect(reasons(s)).toContain("belong to the project “demo”");
  });
  it("opens a page without headings and a quest with a single step", () => {
    const s = build({ "note.md": "Only a sentence.", "other.md": "", "game.json": records({ quests: [{ id: "q", title: "Short", start: "a", nodes: [{ id: "a", kind: "end", title: "Done" }] }] }) });
    expect(s.pages.map(p => p.headings)).toEqual([[], []]);
    expect(s.quests[0]).toMatchObject({ links: [] });
    expect(() => index(s.quests[0])).not.toThrow();
  });
  it("reads quests and drops paths to steps that don't exist", () => {
    const q = { id: "q", title: "The weir", state: "proposal", start: "a", nodes: [{ id: "a", kind: "notice", title: "A note" }, { id: "b", kind: "end", title: "Done" }, { id: "c", kind: "teleport", title: "?" }], links: [{ from: "a", to: "b" }, { from: "a", to: "c" }] };
    const s = build({ "game.json": records({ quests: [q, { ...q, id: "q2", start: "zz" }] }) });
    expect(s.quests).toHaveLength(1);
    expect(s.quests[0]).toMatchObject({ basis: "hypothesis", links: [{ from: "a", to: "b" }] });
    expect(s.quests[0].nodes).toHaveLength(2);
  });
});

describe("a process table", () => {
  const table = { p: [
    process("t.twist", "Lay sedge line", [["Sedge", 3, 1]], "Sedge cord", { qty: 2, station: "None" }),
    process("t.net", "Knot a net", [["Sedge cord", 4, 2], ["Cork", 1, 0]], "Net", { fire: true }),
  ], ranks: [{ cap: 30, time: 1, fatigue: 1, steps: 1, bowls: 2, batch: 1, title: "New" }, { cap: 32, time: 0.9, fatigue: 1, steps: 1, bowls: 2, batch: 1, title: "New" }] };
  const s = build({ "table.json": table });
  const by = new Map(s.records.map(r => [r.id, r]));
  it("keeps every process and says that it may not be an item", () => {
    expect(s.problems).toEqual([]);
    expect(by.get("t.net")).toMatchObject({ kind: "process", title: "Knot a net", profession: "Weaving", rank: 2, tool: "Needle", station: "Wide loom", minigame: "None", yield: 1 });
    expect(by.get("t.net")!.missing![0]).toMatch(/result is an item/);
    expect(by.get("t.net")!.facts!.map(f => f.label)).toEqual(["Result", "Fire"]);
    expect(by.get("t.twist")).toMatchObject({ station: "None", yield: 2 });
    expect(s.ranks.map(r => [r.rank, r.cap])).toEqual([[0, 30], [1, 32]]);
  });
  it("makes records from names, unconfirmed, with their gaps", () => {
    expect(["name:sedge", "name:cork", "name:sedge-cord", "name:net"].map(id => by.get(id)?.kind)).toEqual(["material", "material", "component", "item"]);
    expect(by.get("name:sedge")!.missing).toEqual(expect.arrayContaining(["Weight", "Drop source", "Grade", "Effects"]));
    expect(by.get("t.net")!.needs).toEqual([{ name: "Sedge cord", record: "name:sedge-cord", count: 4, qualityWeight: 2 }, { name: "Cork", record: "name:cork", count: 1, qualityWeight: 0 }]);
    const things = s.edges.filter(e => e.rel !== "teaches");
    expect(things).toHaveLength(5);
    expect(things.every(e => e.basis === "name" && /name only/.test(e.note!))).toBe(true);
    expect(s.edges.filter(e => e.from === "profession:weaving" && e.basis === "source")).toHaveLength(2);
  });
  it("uses a stated record with exactly that name, still unconfirmed, but not one of two", () => {
    const joined = build({ "a.json": records({ records: [{ id: "m1", kind: "material", title: "sedge" }, { id: "m2", kind: "material", title: "Cork" }, { id: "m3", kind: "material", title: "Cork" }] }), "table.json": table });
    expect(joined.edges).toContainEqual(expect.objectContaining({ from: "m1", to: "t.twist", basis: "name" }));
    expect(joined.records.some(r => r.id === "name:cork")).toBe(true);
    expect(joined.records.some(r => r.id === "name:sedge")).toBe(false);
  });
});

describe("pages", () => {
  it("reads front matter, headings, links and mentions", () => {
    const s = build({
      "docs/README.md": "# Start here\n\n[Nets](nets/making.md#cork-floats), [outside](../../x.md), [art](art/net-v2.webp) and [web](https://example.com/a.md).",
      "docs/nets/making.md": "---\ntitle: Making nets\nstate: Proposed\nowner: Ilse\n---\n# Nets\n\n3 May 2026 · Draft\n\n```md\n# not a heading\n```\n## Cork floats\n## Cork floats\nTie a sedge cord to the net. Sedge is common.\n\nBroken in the wild\n---\n",
      "docs/art/net-v1.webp": "", "docs/art/net-v2.webp": "",
      "t.json": { p: [process("t.twist", "Lay sedge line", [["Sedge", 3, 1]], "Sedge cord")] },
    });
    const [guide, page] = s.pages;
    expect(guide).toMatchObject({ id: "docs/README.md", title: "Start here", pinned: true, system: "Docs" });
    expect(page).toMatchObject({ title: "Making nets", system: "Nets", state: "proposal", owner: "Ilse", date: "2026-05-03" });
    expect(page.markdown.startsWith("# Nets")).toBe(true);
    expect(page.headings).toEqual([{ level: 1, title: "Nets", id: "nets" }, { level: 2, title: "Cork floats", id: "cork-floats" }, { level: 2, title: "Cork floats", id: "cork-floats-1" }, { level: 2, title: "Broken in the wild", id: "broken-in-the-wild" }]);
    expect(s.edges.filter(e => e.from === guide.id).map(e => [e.to, e.basis])).toEqual([["docs/nets/making.md", "source"], ["docs/art/net-v2.webp", "source"]]);
    expect(s.edges.filter(e => e.from === page.id).map(e => [e.to, e.basis, e.note])).toEqual([["name:sedge-cord", "name", "Mentioned in “Making nets”"], ["name:sedge", "name", "Mentioned in “Making nets”"]]);
  });
  it("doesn't guess a state, a date or markup away", () => {
    const [p] = build({ "a.md": "# Boats <script>x</script>\n\nThis was released on 3 May 2026 and is implemented." }).pages;
    expect(p.state ?? p.date ?? p.system).toBeUndefined();
    expect(p.markdown).toContain("<script>");
  });
  it("matches titles whole, longest first, with one word only in its own capitals", () => {
    const m = new Mentions([{ id: "1", title: "Tarn" }, { id: "2", title: "Tarn reed" }, { id: "3", title: "Maker's mark" }, { id: "4", title: "Ax" }]);
    expect(m.in("An tarn reed. TARN REED! Tarnside, tarn, reed. A maker's mark. Ax. Tarn", 9)).toEqual([["2", 2], ["3", 1], ["1", 1]]);
  });
  it("makes the anchors that GitHub makes", () => {
    expect(slug("Who's there? `Two` friends")).toBe("whos-there-two-friends");
    expect(headings("# **Bold** and [a link](x.md) #\n    # code\n#hash").map(h => h.title)).toEqual(["Bold and a link"]);
  });
  it("resolves links only inside the import", () => {
    expect(resolvePath("a/b/c.md", "../d%20e.md?x#y")).toBe("a/d e.md");
    for (const link of ["../../../x.md", "https://a/b.md", "/etc/x", "javascript:x", "%zz", "#top"]) expect(resolvePath("a/b/c.md", link)).toBeNull();
    expect(date("31 February 2026")).toBeUndefined();
  });
});

describe("economy rows", () => {
  const csv = "logins,mix,scenario,net_c,note\r\n100,ordinary,none,-12,\"a, b\"\r\n100,ordinary,fee,1.5,\r\n";
  it("parses numbers from CSV and accepts the same rows again as JSON", () => {
    const s = build({ "weekly.csv": csv, "weekly.json": { rows: [{ logins: 100, mix: "ordinary", scenario: "none", net_c: -12 }] } });
    expect(s.economy!.rows).toEqual([{ logins: 100, mix: "ordinary", scenario: "none", net_c: -12, note: "a, b" }, { logins: 100, mix: "ordinary", scenario: "fee", net_c: 1.5, note: "" }]);
    expect(s.problems).toEqual([]);
  });
  it("reports rows that disagree, are cut short or belong to another table", () => {
    const s = build({ "a.json": [{ logins: 100, mix: "ordinary", scenario: "none", net_c: 5 }], "weekly.csv": csv + "100,x\n", "z.csv": "a,b\n1,2\n" });
    expect(s.economy!.rows).toHaveLength(2);
    expect(reasons(s)).toMatch(/differ from an earlier row[\s\S]*different number of columns[\s\S]*doesn't know what this table is/);
  });
});

describe("pictures", () => {
  it("reads the role from the path and compares versions of one thing", () => {
    const s = build({ "art/net-v1.webp": "", "art/net-v2.webp": "", "art/plate1.webp": "", "art/plate2.webp": "", "screenshots/dock.webp": "", "clips/gameplay-dock.webm": "" });
    expect(s.media.map(m => [m.title, m.role, m.compareWith])).toEqual([["Net v1", "concept", undefined], ["Net v2", "concept", "art/net-v1.webp"], ["Plate1", "concept", undefined], ["Plate2", "concept", undefined], ["Gameplay dock", "gameplay", undefined], ["Dock", "screenshot", undefined]]);
  });
  it("links stated pictures firmly and equal names loosely", () => {
    const s = build({ "g/game.json": records({
      records: [{ id: "net", kind: "item", title: "Net" }, { id: "cork", kind: "item", title: "Cork", media: ["art/float.webp", "gone.webp"] }],
      media: [{ id: "m-float", path: "art/float.webp", title: "A float", role: "model", origin: "Drawn by Ilse" }, { path: "art/net-v1.webp", sha256: "b".repeat(64), title: "Changed" }],
      decisions: [{ id: "d", scope: "concept", verdict: "approve", record: "cork", media: { id: "g/art/float.webp", sha256: "a".repeat(64) } }],
    }), "g/art/float.webp": "", "g/art/net-v1.webp": "" });
    expect(s.media[0]).toMatchObject({ id: "m-float", title: "A float", role: "model", origin: "Drawn by Ilse", records: ["cork"] });
    expect(s.media[1]).toMatchObject({ title: "Net v1", records: ["net"] });
    expect(s.records.map(r => r.media)).toEqual([undefined, ["m-float"]]);
    expect(s.edges).toEqual([expect.objectContaining({ from: "g/art/net-v1.webp", to: "net", basis: "name" })]);
    expect(s.decisions[0].media!.id).toBe("m-float");
    expect(reasons(s)).toMatch(/changed since they were described[\s\S]*cork \(gone\.webp\)/);
  });
});

describe("bad and hostile files", () => {
  it("reports each and keeps the rest", () => {
    const s = build({ "a.json": "{", "b.json": "[1]", "c.json": "null", "d.json": { schema: 9, records: [{ id: "n", kind: "item", title: "New" }] }, "e.json": records({ records: [null, 4, { id: "x" }, { id: { a: 1 }, title: "T" }, { id: "ok", kind: 7, title: "Fine", rank: "8", needs: "all", tags: [1, "a", "a"], state: "beta" }], edges: {}, decisions: [{ verdict: "maybe" }], delivery: [{ record: "ok", url: "javascript:alert(1)" }] }) });
    expect(s.records).toEqual([{ id: "ok", kind: "other", title: "Fine", tags: ["a"], source: { path: "e.json", anchor: "ok", revision: "v3" } }]);
    expect(s.delivery).toEqual([]);
    expect(new Set(s.problems.map(p => p.path))).toEqual(new Set(["a.json", "b.json", "c.json", "d.json", "e.json"]));
  });
  it("can't reach object prototypes", () => {
    const s = build({ "a.json": '{"records":[{"id":"__proto__","kind":"item","title":"constructor","__proto__":{"polluted":"yes"},"constructor":"x"}],"edges":[["__proto__","relatedTo","toString"]],"rows":[{"logins":1,"mix":"a","scenario":"b","__proto__":7}]}', "catalog.json": '{"files":[],"sources":{"__proto__":"abcdef1"}}' });
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    expect(s.records).toHaveLength(1);
    expect(s.edges).toEqual([]);
    expect(Object.keys(s.economy!.rows[0])).toEqual(["logins", "mix", "scenario"]);
    expect(Object.keys(s.commits)).toEqual([]);
  });
  it("gives the same result whatever the order of the files", () => {
    const a = { "a.json": records({ records: [{ id: "x", kind: "item", title: "One" }] }), "b.json": records({ records: [{ id: "x", kind: "item", title: "Two" }] }), "c.md": "# One day\nTwo" };
    expect(build(Object.fromEntries(Object.entries(a).reverse()))).toEqual(build(a));
  });
  it("stays quick with 5,000 records and long pages", () => {
    const p = Array.from({ length: 5000 }, (_, i) => process("t." + i, "Weave cloth number " + i, [["Yarn " + i, 1, 1], ["Dye " + i % 50, 1, 0]], "Cloth " + i));
    const prose = Array.from({ length: 6000 }, (_, i) => `Lay out yarn ${i % 5000} and weave cloth number ${i % 77}.`).join("\n");
    const start = performance.now();
    const s = build({ "t.json": { p }, ...Object.fromEntries(Array.from({ length: 10 }, (_, i) => [`docs/p${i}.md`, `# Page ${i}\n${prose}`])) });
    const took = performance.now() - start;
    expect(s.records).toHaveLength(5000 + 5000 + 50 + 5000 + 1);
    expect(s.edges.filter(e => e.from === "docs/p1.md")).toHaveLength(60);
    expect(took).toBeLessThan(5000);
  });
});

describe("buildSnapshot", () => {
  beforeEach(() => { files.map.clear(); files.broken.clear(); files.inTauri = true; files.calls = 0; });
  it("gives an empty snapshot in the app and the sample in the browser preview", async () => {
    expect(await buildSnapshot("p", "r", "L")).toMatchObject({ revision: "r", records: [], pages: [], media: [], problems: [] });
    files.inTauri = false;
    const s = await buildSnapshot("p", "r", "L");
    expect(s).toMatchObject({ revision: "r", label: "L" });
    expect(s.records.length).toBeGreaterThan(5);
  });
  it("reads in batches and goes on after an unreadable file", async () => {
    for (let i = 0; i < 100; i++) files.map.set(`p${i}.md`, "# Page " + i);
    expect((await buildSnapshot("p", "r", "L")).pages).toHaveLength(100);
    expect(files.calls).toBe(3);
    files.broken.add("p7.md");
    const s = await buildSnapshot("p", "r", "L");
    expect(s.pages).toHaveLength(99);
    expect(s.problems).toEqual([{ path: "p7.md", reason: "Couldn't be read." }]);
  });
  it("fails when no file can be read at all", async () => {
    files.map.set("a.md", "# A");
    files.broken.add("a.md");
    await expect(buildSnapshot("p", "r", "L")).rejects.toBe("Damaged file");
  });
});

it("takes a study's own assumptions from a file beside its rows", () => {
  const row = { logins: 100, mix: "ordinary", scenario: "none", net_c: 5 };
  const s = build({ "a-notes.json": { schema: 1, economy: { assumptions: { jobPay: 9 } } }, "study.json": { rows: [row], fee_c: { order: 3 }, assumptions: { jobPay: 1 } } });
  expect(s.economy).toEqual({ rows: [row], assumptions: { jobPay: 9 }, fees: { order: 3 } });
  expect(s.problems).toEqual([]);
});
