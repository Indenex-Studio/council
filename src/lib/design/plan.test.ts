import { expect, it } from "vitest";
import { ago, fits, flat, found, lanesOf, roadmapOf, rowsOf, span, tagCounts, tagsOf, treeOf, type Lane, type Part, type Plan, type PlanCard, type PlanDoc } from "./plan";

const card = (number: number, lane: Lane | null, part: string | null = null, more: Partial<PlanCard> = {}): PlanCard => ({
  id: "c" + number, number, title: "Card " + number, url: null, kind: "issue", open: true, lane, column: null, reason: "", category: null, tags: [], assignees: [], workers: [], waiting: null, part, updated_at: number, ...more });
const part = (id: string, parent: string | null, title = id): Part => ({ id, parent, kind: "System", title, summary: "", by: "You", updated_at: 1 });
const doc = (id: string, at: string | null): PlanDoc => ({ id, title: "Doc " + id, version: 1, author: "You", updated_at: 1, cards: [], behind: null, part: at });
const plan = (more: Partial<Plan>): Plan => ({ auto: true, problem: null, board: null, columns: [], lanes: { planned: null, progress: null, testing: null, done: null }, cards: [], docs: [], parts: [], log: [], fetched_at: 0, ...more });
const all = { q: "", category: null, tag: null };

it("puts the newest change first, and shows a lane for the rest only when there is a rest", () => {
  const lanes = lanesOf([card(1, "planned"), card(3, "planned"), card(2, "done")], all);
  expect(lanes.map(l => l.cards.map(c => c.number))).toEqual([[3, 1], [], [], [2]]);
  expect(lanesOf([card(1, null)], { ...all, q: "nothing like it" }).at(-1)).toMatchObject({ id: null, cards: [] });
});
it("finds cards by number, tag, kind and worker together", () => {
  const cards = [card(7, "progress", null, { category: "Art", tags: ["animals"], workers: [{ id: "t", number: 4, title: "Heron flight", stage: "running", pr_url: null }] }), card(8, "progress")];
  const hits = (f: Partial<typeof all> & object) => lanesOf(cards, { ...all, ...f })[1].cards.map(c => c.number);
  expect(hits({ q: "heron #7 ART" })).toEqual([7]);
  expect(hits({ q: "heron #8" })).toEqual([]);
  expect(lanesOf(cards, { ...all, category: "Art", tag: "animals" })[1].cards).toHaveLength(1);
});
it("reads typed tags once each, and counts the ones in use", () => {
  expect(tagsOf(" fishing, Fishing,, slow   water ")).toEqual(["fishing", "slow water"]);
  expect(tagCounts([card(1, "done", null, { tags: ["b", "a"] }), card(2, "done", null, { tags: ["b"] })])).toEqual([["b", 2], ["a", 1]]);
});
it("counts completed cards through everything inside a part", () => {
  const [top] = treeOf(plan({ parts: [part("a", null), part("b", "a"), part("c", "b")], cards: [card(1, "done", "c"), card(2, "testing", "b"), card(3, "done", "a")], docs: [doc("d", "c")] }));
  expect([top.done, top.total]).toEqual([2, 3]);
  expect(flat([top]).map(n => [n.part.id, n.path, n.docs.length])).toEqual([["a", [], 0], ["b", ["a"], 0], ["c", ["a", "b"], 1]]);
});
it("keeps a part whose parent is gone, at the top", () => {
  expect(treeOf(plan({ parts: [part("a", "gone")] })).map(n => n.part.id)).toEqual(["a"]);
});
it("refuses to put a part into itself or something inside it", () => {
  const tree = treeOf(plan({ parts: [part("a", null), part("b", "a"), part("c", "b"), part("d", null)] }));
  expect([fits(tree, "a", "c"), fits(tree, "a", "a"), fits(tree, "a", "d"), fits(tree, "c", null), fits(tree, "c", "a")]).toEqual([false, false, true, true, true]);
});
it("keeps the parts above whatever was found", () => {
  const tree = treeOf(plan({ parts: [part("a", null), part("b", "a"), part("d", null)], cards: [card(12, "done", "b", { title: "Night market" })] }));
  expect(found(tree, " ")).toBeNull();
  expect([...found(tree, "#12 market")!]).toEqual(["a", "b"]);
  expect(found(tree, "nowhere")!.size).toBe(0);
});
it("gives each part with cards a row, and the rest a last one", () => {
  const p = plan({ parts: [part("a", null), part("b", "a")], cards: [card(1, "done", "b"), card(2, "planned", "gone"), card(3, "planned")] });
  expect(rowsOf(p, all).map(r => [r.node?.part.id ?? null, r.lanes.flatMap(l => l.cards.map(c => c.number))])).toEqual([["b", [1]], [null, [3, 2]]]);
  expect(rowsOf(p, { ...all, q: "#1" }).map(r => r.node?.part.id)).toEqual(["b"]);
});
it("says how long ago in words", () => {
  const now = 10 * 86_400_000;
  expect([ago(now + 5, now), ago(now - 5 * 60_000, now), ago(now - 3 * 3_600_000, now), ago(now - 30 * 3_600_000, now)]).toEqual(["just now", "5 min ago", "3 h ago", "yesterday"]);
});
it("puts phases side by side by their number, wherever they are in the tree", () => {
  const map = roadmapOf(plan({
    parts: [part("game", null), part("two", "game", "Phase 2: The market"), part("one", "game", "PHASE 1 - First playable"), part("core", "one", "Fishing"), part("deep", "core"), part("nested", "one", "Phase 3: a goal"), part("other", null)],
    cards: [card(1, "done", "deep"), card(2, "progress", "core"), card(3, "planned", "one"), card(4, "done", "other"), card(5, "done")] }));
  expect(map.phases.map(p => [p.label, p.title, p.done, p.cards.length])).toEqual([["Phase 1", "First playable", 1, 3], ["Phase 2", "The market", 0, 0]]);
  expect(map.phases[0].goals.map(g => [g.node?.part.id ?? null, g.cards.map(c => c.number)])).toEqual([["core", [2, 1]], ["nested", []], [null, [3]]]);
  expect([map.named, map.done, map.total, map.loose.map(c => c.number)]).toEqual([true, 1, 3, [4, 5]]);
});
it("shows the parts at the top until there are phases", () => {
  const map = roadmapOf(plan({ parts: [part("a", null, "Phased array"), part("b", "a"), part("c", null, "Stage 4")].slice(0, 2), cards: [card(1, "done", "b")] }));
  expect([map.named, map.phases.map(p => [p.label, p.title, p.done])]).toEqual([false, [["", "Phased array", 1]]]);
  expect(roadmapOf(plan({ parts: [part("a", null, "Phase 1")] })).phases[0]).toMatchObject({ label: "Phase 1", title: "Phase 1" });
});
it("says a length of time in words", () => {
  expect([1, 15, 60, 90, 240].map(span)).toEqual(["minute", "15 minutes", "hour", "90 minutes", "4 hours"]);
});
