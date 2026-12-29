import { expect, it } from "vitest";
import { sample } from "./sample";
import { begin, check, choices, index, layout, take, undo, type Step } from "./quests";
import type { QuestGraph, QuestLink, QuestNode } from "./types";

const orchard = sample.quests[0];
const quest = (nodes: Partial<QuestNode>[], links: QuestLink[], start = "a"): QuestGraph => ({ id: "q", title: "Q", basis: "source", start, links, nodes: nodes.map(n => ({ kind: "explore", title: n.id!.toUpperCase(), ...n }) as QuestNode) });
const texts = (g: QuestGraph, level = "problem") => check(g).filter(p => p.level === level).map(p => p.text);
function play(g: QuestGraph, ...labels: string[]): Step[] {
  const ix = index(g);
  return labels.reduce((path, label) => take(ix, path, choices(ix, path).find(c => c.link.label === label)!.link), begin(g)!);
}

it("plays the sample alone and together, and says why a choice is closed", () => {
  const ix = index(orchard);
  const alone = play(orchard, "Take the job", "Go alone");
  const hold = choices(ix, alone).find(c => c.to.id === "hold")!;
  expect(hold.open).toBe(false);
  expect(hold.closed).toEqual(["Needs “friend”. You get it from “Share it with a friend”."]);
  expect(take(ix, alone, hold.link)).toBe(alone);
  const end = play(orchard, "Take the job", "Go alone", "Hack through the briar", "Search the den", "Take the rope back", "Tell her what you saw");
  expect(end.map(s => s.node)).toEqual(["notice", "party", "gate", "fox", "proof", "miller", "paid"]);
  expect(end.at(-1)!.flags).toEqual(["job", "fox-beaten", "proof"]);

  const both = play(orchard, "Take the job", "Share it with a friend", "Hold and clear");
  expect(both.at(-1)).toMatchObject({ node: "hold", gained: ["quiet"], flags: ["job", "friend", "quiet"] });
  expect(undo(both).at(-1)).toMatchObject({ node: "gate", flags: ["job", "friend"] });
  expect(undo(begin(orchard)!)).toHaveLength(1);
});

it("finds nothing wrong with the sample", () => {
  expect(texts(orchard)).toEqual([]);
  expect(texts(orchard, "note")).toEqual(["Nothing asks for “job”, “quiet” yet."]);
});

it("lets a choice set what the next step asks for, and closes on a forbidden flag", () => {
  const g = quest([{ id: "a" }, { id: "b", kind: "end", requires: ["key", "!noise"] }], [{ from: "a", to: "b", label: "Go", sets: ["key"] }, { from: "a", to: "a", label: "Shout", sets: ["noise"] }]);
  expect(play(g, "Go").at(-1)!.node).toBe("b");
  expect(choices(index(g), play(g, "Shout"))[0].closed).toEqual(["Closed because you already have “noise”."]);
  expect(texts(g)).toEqual([expect.stringContaining("round forever")]);
});

it("reports unreachable steps, dead ends and missing links", () => {
  const list = texts(quest([{ id: "a" }, { id: "b" }, { id: "c", kind: "end" }, { id: "x" }], [{ from: "a", to: "b" }, { from: "a", to: "c" }, { from: "b", to: "nowhere" }]));
  expect(list).toEqual([expect.stringContaining("doesn't exist"), "No way leads to “X”.", expect.stringMatching(/“B” is a dead end/)]);
});

it("reports conditions that nobody sets and requirements that contradict each other", () => {
  const list = texts(quest([{ id: "a", sets: ["k"] }, { id: "b", requires: ["lamp"] }, { id: "c", kind: "end" }, { id: "d", requires: ["k", "!k"], kind: "end" }],
    [{ from: "a", to: "b" }, { from: "a", to: "c" }, { from: "a", to: "d" }, { from: "b", to: "c" }]));
  expect(list).toContain("“D” needs “k” and forbids it at the same time.");
  expect(list).toContain("Nothing in this quest gives “lamp”, but “B” asks for it.");
  expect(list).toContain("A way leads to “B”, “D”, but its conditions can never be met.");
});

it("finds a player who took the wrong way and is stuck", () => {
  const list = texts(quest([{ id: "a" }, { id: "b" }, { id: "c", kind: "end" }], [{ from: "a", to: "b", label: "Quick" }, { from: "a", to: "b", label: "Careful", sets: ["key"] }, { from: "b", to: "c", requires: ["key"] }]));
  expect(list).toEqual(["A player can get stuck at “B”: with nothing gathered, every choice is closed."]);
});

it("tells a loop with a way out from one without", () => {
  const ring: QuestLink[] = [{ from: "a", to: "b" }, { from: "b", to: "a" }];
  expect(texts(quest([{ id: "a" }, { id: "b" }], ring))).toEqual([expect.stringContaining("No ending"), expect.stringContaining("round forever")]);
  const out = quest([{ id: "a" }, { id: "b" }, { id: "c", kind: "reward" }], [...ring, { from: "b", to: "c" }]);
  expect(texts(out)).toEqual([]);
  expect(texts(out, "note")).toEqual([expect.stringContaining("can be repeated")]);
});

it("handles a missing start, no steps and too many combinations", () => {
  expect(begin(quest([], []))).toBeNull();
  expect(texts(quest([], []))).toEqual(["The quest names a first step that doesn't exist."]);
  const many = quest([{ id: "a" }, { id: "z", kind: "end" }], [{ from: "a", to: "z" }, ...Array.from({ length: 30 }, (_, i) => ({ from: "a", to: "a", sets: ["f" + i] }))]);
  expect(check(many, 500).map(p => p.text)).toContainEqual(expect.stringContaining("too many combinations"));
  expect(check(many, 500).filter(p => p.level === "problem")).toEqual([]);
});

it("lays steps out by the author's positions or by distance, also in a circle", () => {
  expect(layout(orchard).get("hold")).toEqual({ column: 3, row: 0 });
  expect(layout(orchard).get("fox")).toEqual({ column: 3, row: 2 });
  const auto = layout(quest([{ id: "a" }, { id: "b" }, { id: "c" }, { id: "d" }], [{ from: "a", to: "b" }, { from: "a", to: "d" }, { from: "b", to: "c" }, { from: "c", to: "d" }, { from: "d", to: "a" }]));
  expect(Object.fromEntries([...auto].map(([id, p]) => [id, p.column]))).toEqual({ a: 0, b: 1, c: 2, d: 3 });
  const same = layout(quest([{ id: "a", x: 5, y: 5 }, { id: "b", x: 5, y: 5 }], []));
  expect(same.get("a")).not.toEqual(same.get("b"));
  const long = quest(Array.from({ length: 6000 }, (_, i) => ({ id: "n" + i })), Array.from({ length: 5999 }, (_, i) => ({ from: "n" + i, to: "n" + (i + 1) })), "n0");
  expect(layout(long).get("n5999")).toEqual({ column: 5999, row: 0 });
});
