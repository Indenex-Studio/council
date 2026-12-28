// A small invented game. It stands in for a real project in tests, `npm run dev` and pull requests.
// Nothing here comes from a real game. Keep it that way: this repository is public.
import type { DesignRecord, Edge, Media, Page, RankRow, Snapshot } from "./types";

const revision = "sample-v2";
const src = (path: string, anchor?: string) => ({ path, anchor, revision });
const rec = (id: string, kind: string, title: string, more: Partial<DesignRecord> = {}): DesignRecord => ({ id, kind, title, source: src("data/records.json", id), ...more });
const edge = (from: string, rel: Edge["rel"], to: string, more: Partial<Edge> = {}): Edge => ({ from, rel, to, basis: "source", ...more });
const recipe = (id: string, title: string, profession: string, rank: number, needs: [string, string, number, number?][], more: Partial<DesignRecord> = {}): DesignRecord =>
  rec(id, "recipe", title, { profession, rank, yield: 1, needs: needs.map(([record, name, count, qualityWeight = 1]) => ({ record, name, count, qualityWeight })), state: "implemented", ...more });

const records: DesignRecord[] = [
  rec("beast", "monster", "Briar fox", { location: "Flooded orchard", summary: "Hunts between the hedges at dusk.", state: "implemented", missing: ["Drop chance of the fang"], media: ["m-fox"] }),
  rec("moth", "monster", "Lantern moth", { location: "Flooded orchard", state: "implemented" }),
  rec("boar", "monster", "Mire boar", { location: "Low fen", state: "implemented", missing: ["Drop chance of the tusk"] }),
  rec("fang", "material", "Briar fang", { rarity: "rare", summary: "A long curved fang. Keeps an edge without grinding.", media: ["m-fang"], missing: ["Weight", "Drop chance"], facts: [{ label: "Stack size", value: "20", basis: "source", source: src("data/records.json", "fang") }] }),
  rec("pelt", "material", "Fox pelt", { rarity: "common" }),
  rec("fiber", "material", "Reed fiber", { rarity: "common", location: "Low fen" }),
  rec("dust", "material", "Moth dust", { rarity: "uncommon", missing: ["Any recipe that uses it in the game"] }),
  rec("tusk", "material", "Boar tusk", { rarity: "uncommon" }),
  rec("ash", "material", "Ash branch", { rarity: "common", location: "Flooded orchard" }),
  rec("ore", "material", "Bog iron", { rarity: "common", location: "Low fen" }),
  rec("coal", "material", "Charcoal", { rarity: "common" }),
  rec("cord", "component", "Reed cord"),
  rec("handle", "component", "Wrapped ash handle", { media: ["m-handle"] }),
  rec("leather", "component", "Soft leather"),
  rec("bar", "component", "Iron bar"),
  rec("blade", "component", "Short blade"),
  recipe("r-cord", "Twist reed cord", "Weaving", 0, [["fiber", "Reed fiber", 3]], { yield: 2, station: "None", minigame: "Coil" }),
  recipe("r-leather", "Tan a fox pelt", "Tanning", 4, [["pelt", "Fox pelt", 1]], { station: "Drying rack" }),
  recipe("r-coal", "Burn charcoal", "Smithing", 0, [["ash", "Ash branch", 2]], { yield: 3, station: "Kiln" }),
  recipe("r-bar", "Smelt bog iron", "Smithing", 6, [["ore", "Bog iron", 3], ["coal", "Charcoal", 1, 0]], { station: "Bloomery", minigame: "Strike" }),
  recipe("r-handle", "Wrap a handle", "Carving", 3, [["ash", "Ash branch", 1, 2], ["cord", "Reed cord", 1]], { tool: "Knife", station: "Bench" }),
  recipe("r-blade", "Forge a short blade", "Smithing", 14, [["bar", "Iron bar", 2, 3], ["coal", "Charcoal", 2, 0]], { tool: "Hammer", station: "Anvil", minigame: "Strike" }),
  recipe("r-iron-knife", "Fit an iron knife", "Smithing", 16, [["blade", "Short blade", 1, 3], ["handle", "Wrapped ash handle", 1, 1]], { station: "Bench" }),
  recipe("craft", "Bind a fang knife", "Carving", 8, [["fang", "Briar fang", 1, 4], ["handle", "Wrapped ash handle", 1, 1], ["cord", "Reed cord", 2, 1]], { state: "proposal", tool: "Knife", station: "Bench", minigame: "Coil", summary: "Proposed: a first trophy weapon that two friends can finish on the day they win the fang.", missing: ["Grade range", "Effect strength"], media: ["m-knife-a", "m-knife-b"] }),
  recipe("r-spear", "Set a tusk spear", "Carving", 18, [["tusk", "Boar tusk", 2, 3], ["ash", "Ash branch", 2, 1], ["cord", "Reed cord", 3, 1]], { state: "playtest", tool: "Knife", station: "Bench" }),
  recipe("r-coat", "Sew a fox coat", "Tanning", 22, [["leather", "Soft leather", 4, 3], ["cord", "Reed cord", 4, 1]], { tool: "Needle", station: "Bench" }),
  rec("knife", "weapon", "Fang knife", { state: "proposal", media: ["m-knife-a", "m-knife-b"], missing: ["Damage", "Weight"] }),
  rec("iron-knife", "weapon", "Iron knife", { state: "released", facts: [{ label: "Damage", value: "7", basis: "source", source: src("data/records.json", "iron-knife") }], media: ["m-iron"] }),
  rec("spear", "weapon", "Tusk spear", { state: "playtest" }),
  rec("coat", "armour", "Fox coat", { state: "implemented" }),
  rec("bleed", "effect", "Thorn bleed", { state: "proposal", summary: "A slow wound that stops when the target rests.", missing: ["Damage per second"] }),
  rec("warmth", "effect", "Warmth", { state: "implemented" }),
  rec("carving", "profession", "Carving"), rec("smithing", "profession", "Smithing"), rec("weaving", "profession", "Weaving"), rec("tanning", "profession", "Tanning"),
  rec("trial", "quest", "The flooded orchard", { state: "playtest", location: "Flooded orchard", summary: "Find out what drained the orchard's gate, alone or with a friend." }),
  rec("den", "dungeon", "Briar den", { state: "proposal", location: "Flooded orchard" }),
];

const made: [string, string][] = [["r-cord", "cord"], ["r-leather", "leather"], ["r-coal", "coal"], ["r-bar", "bar"], ["r-handle", "handle"], ["r-blade", "blade"], ["r-iron-knife", "iron-knife"], ["craft", "knife"], ["r-spear", "spear"], ["r-coat", "coat"]];
const edges: Edge[] = [
  edge("beast", "drops", "fang", { note: "rare" }), edge("beast", "drops", "pelt", { note: "common" }), edge("moth", "drops", "dust", { note: "uncommon" }), edge("boar", "drops", "tusk", { note: "uncommon" }),
  ...records.flatMap(r => (r.needs ?? []).flatMap(n => n.record ? [edge(n.record, "inputTo", r.id, { count: n.count })] : [])),
  ...made.map(([from, to]) => edge(from, "makes", to, { count: records.find(r => r.id === from)!.yield })),
  ...records.filter(r => r.kind === "recipe").map(r => edge(r.profession!.toLowerCase(), "teaches", r.id)),
  edge("knife", "hasEffect", "bleed", { basis: "hypothesis" }), edge("coat", "hasEffect", "warmth"),
  edge("knife", "canBeUsedIn", "trial"), edge("iron-knife", "canBeUsedIn", "trial"), edge("spear", "canBeUsedIn", "den", { basis: "hypothesis" }),
  edge("first-trophy", "relatedTo", "fang"), edge("first-trophy", "relatedTo", "craft"), edge("first-trophy", "relatedTo", "knife"),
  edge("orchard", "relatedTo", "trial"), edge("orchard", "relatedTo", "beast", { basis: "name", note: "Mentioned in “The flooded orchard”" }),
  edge("dust", "relatedTo", "bleed", { basis: "name", note: "Both pages mention thorns. Not confirmed." }),
];

const page = (id: string, title: string, system: string, markdown: string, more: Partial<Page> = {}): Page => ({
  id, title, system, path: `docs/${id}.md`, date: "2026-12-20", markdown,
  headings: [...markdown.matchAll(/^(#{1,3}) (.+)$/gm)].map(m => ({ level: m[1].length, title: m[2], id: m[2].toLowerCase().replace(/[^\p{L}\p{N}]+/gu, "-").replace(/^-|-$/g, "") })), ...more,
});
const pages: Page[] = [
  page("first-trophy", "A first trophy", "Combat", "# A first trophy\n\nTwo friends win a **briar fang**. What can they do with it today?\n\n## Keep it\n\nBind it into a knife. A carver of rank 8 can do it at any bench.\n\n## Trade it\n\nA fang is light and rare, so it sells in every town.\n\n## Open questions\n\n- Should the knife cause a bleed?\n- Is one fang enough?\n", { state: "proposal", owner: "Mara", pinned: true }),
  page("crafting", "How crafting works", "Crafting", "# How crafting works\n\nEvery recipe names its materials, a station and sometimes a tool.\n\n## Quality\n\nThe quality of a piece depends on the stock, the maker's rank and how well the work was done. A rank sets the best quality that can be reached.\n\n| Rank | Best quality |\n|---:|---:|\n| 0 | 30 |\n| 50 | 70 |\n| 100 | 100 |\n\n## Batches\n\nExperienced makers can work several pieces at once.\n", { state: "implemented", owner: "Ilse", pinned: true }),
  page("coin", "Where the coin goes", "Economy", "# Where the coin goes\n\nCoin that one player pays another only changes hands. Coin paid to the game is gone.\n\n## The market fee\n\nA stall sale of 100c destroys 2c.\n\n## A proposed order fee\n\nAn order fee of 4c that replaces three stall sales removes 2c **less** than before.\n", { state: "proposal", owner: "Mara", pinned: true }),
  page("orchard", "The flooded orchard", "Quests", "# The flooded orchard\n\nThe gate stands open and the water has no current.\n\n## Alone or together\n\nBoth ways reach the end. Together, one of you can hold the gate.\n\n## Reward\n\nBring proof back to the miller.\n", { state: "playtest", owner: "Tove" }),
];

const media = (id: string, title: string, role: Media["role"], records: string[], more: Partial<Media> = {}): Media => ({ id, title, path: `art/${id}.webp`, kind: "image", role, sha256: id.split("").map(c => c.charCodeAt(0).toString(16)).join("").padEnd(64, "0").slice(0, 64), bytes: 48_000, origin: "Invented for the sample", records, ...more });

const TITLES = ["Beginner", "Apprentice", "Journeyman", "Expert", "Master"];
const ranks: RankRow[] = Array.from({ length: 101 }, (_, rank) => ({
  rank, title: TITLES[Math.min(4, Math.floor(rank / 25))], cap: Math.round(30 + 70 * (1 - (1 - rank / 100) ** 1.4)),
  time: +(1 - rank * 0.005).toFixed(3), fatigue: +(1 - rank * 0.004).toFixed(3), steps: +(1 - rank * 0.006).toFixed(3),
  bowls: 3 + Math.floor(rank / 34), batch: rank >= 60 ? 10 : rank >= 30 ? 5 : 1,
}));

export const sample: Snapshot = {
  schema: 1, project: "Sample game", revision, label: "Sample, version 2", date: "2026-12-20", commits: { game: "1111111111111111111111111111111111111111" },
  records, edges, pages, ranks,
  media: [
    media("m-fang", "Briar fang, study", "concept", ["fang"]), media("m-fox", "Briar fox at dusk", "concept", ["beast"]), media("m-handle", "Wrapped handle", "concept", ["handle"]),
    media("m-knife-a", "Fang knife, first sketch", "concept", ["knife", "craft"]), media("m-knife-b", "Fang knife, simpler handle", "concept", ["knife", "craft"], { compareWith: "m-knife-a" }),
    media("m-iron", "Iron knife in the game", "screenshot", ["iron-knife"]),
  ],
  quests: [{
    id: "q-orchard", title: "The flooded orchard", state: "playtest", basis: "source", start: "notice", summary: "A small branching job for one or two players.",
    nodes: [
      { id: "notice", kind: "notice", title: "A wet notice", text: "“Orchard under water. Gate won't shut. Pays 60c.” The ink has run.", sets: ["job"], x: 0, y: 1 },
      { id: "party", kind: "party", title: "Go alone or share the job?", text: "A friend can take the same notice. You then share what you find.", x: 1, y: 1 },
      { id: "gate", kind: "explore", title: "The orchard gate", text: "The gate is jammed with briar. Something has been chewing on it.", x: 2, y: 1, records: ["ash"] },
      { id: "hold", kind: "condition", title: "Hold the gate together", text: "One of you holds the gate while the other clears the roots.", requires: ["friend"], sets: ["quiet"], x: 3, y: 0 },
      { id: "fox", kind: "combat", title: "The briar fox", text: "The noise brings the fox out of the hedge.", sets: ["fox-beaten"], records: ["beast"], x: 3, y: 2 },
      { id: "proof", kind: "search", title: "Look for proof", text: "Under the roots lies a cut sluice rope. This was no accident.", sets: ["proof"], x: 4, y: 1 },
      { id: "miller", kind: "return", title: "Back to the miller", text: "The miller turns the rope over in her hands and says nothing for a while.", requires: ["proof"], x: 5, y: 1 },
      { id: "paid", kind: "reward", title: "Paid, and a question", text: "60c each. The miller asks whether you'd look at the upper sluice.", x: 6, y: 1, records: ["trial"] },
    ],
    links: [
      { from: "notice", to: "party", label: "Take the job" },
      { from: "party", to: "gate", label: "Go alone" }, { from: "party", to: "gate", label: "Share it with a friend", sets: ["friend"] },
      { from: "gate", to: "hold", label: "Hold and clear", requires: ["friend"] }, { from: "gate", to: "fox", label: "Hack through the briar" },
      { from: "hold", to: "proof", label: "Search the roots" }, { from: "fox", to: "proof", label: "Search the den", requires: ["fox-beaten"] },
      { from: "proof", to: "miller", label: "Take the rope back" }, { from: "miller", to: "paid", label: "Tell her what you saw" },
    ],
  }],
  delivery: [
    { record: "trial", url: "https://github.com/example/sample-game/pull/12", note: "The gate and the fox" },
    { record: "iron-knife", url: "https://github.com/example/sample-game/pull/7" },
    { record: "craft", url: "https://github.com/example/sample-game/issues/15", note: "Fang knife proposal" },
  ],
  decisions: [
    { id: "d1", record: "knife", revision: "sample-v1", scope: "concept", verdict: "revise", reason: "Simplify the handle.", by: "Mara", media: { id: "m-knife-a", sha256: "0".repeat(64) }, alternatives: "Keep the carved grip and raise the rank to 14.", tradeoffs: "Less of a trophy, but two friends can finish it on the first day." },
  ],
  problems: [],
};
