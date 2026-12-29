import { expect, it } from "vitest";
import { blocks, compareLines, counts, diff, wordChanges } from "./compare";

const apply = (a: string[], b: string[]) => {
  const d = diff(a, b);
  expect(d.filter(c => c.change !== "added").map(c => a[c.a])).toEqual(a);
  expect(d.filter(c => c.change !== "removed").map(c => b[c.b])).toEqual(b);
  for (const c of d) if (c.change === "same") expect(a[c.a]).toBe(b[c.b]);
  return d;
};
/** The length of the longest common subsequence, the slow and obvious way. */
const common = (a: string[], b: string[]) => {
  let row = Array(b.length + 1).fill(0);
  for (const x of a) { const next = [0]; b.forEach((y, j) => next.push(x === y ? row[j] + 1 : Math.max(row[j + 1], next[j]))); row = next; }
  return row[b.length];
};
it("finds the smallest change between two lists", () => {
  let seed = 7;
  const random = (n: number) => (seed = (seed * 1103515245 + 12345) % 2147483648) % n;
  for (let i = 0; i < 400; i++) {
    const list = () => Array.from({ length: random(14) }, () => "abcd"[random(4)]);
    const a = list(), b = list();
    expect(apply(a, b).filter(c => c.change === "same")).toHaveLength(common(a, b));
  }
});
it("gives up on two long texts that have nothing in common, but stays correct", () => {
  apply(Array.from({ length: 4000 }, (_, i) => "a" + i), Array.from({ length: 4000 }, (_, i) => "b" + i));
});
it("lists removed lines before added ones and marks the words that changed", () => {
  const lines = compareLines("one\nA fee of 2c is paid.\nend", "one\nA fee of 4c is paid.\nend\nmore\n");
  expect(lines.map(l => [l.change, l.old, l.new])).toEqual([["same", 1, 1], ["removed", 2, undefined], ["added", undefined, 2], ["same", 3, 3], ["added", undefined, 4]]);
  expect(lines[2].pieces!.filter(p => p.changed).map(p => p.text)).toEqual(["4c"]);
  expect(counts(lines)).toEqual({ added: 2, removed: 1 });
  expect(wordChanges("salt and iron", "every other thing")).toBeUndefined();
});
it("ignores line endings and handles an empty side", () => {
  expect(counts(compareLines("a\r\nb\r\n", "a\nb"))).toEqual({ added: 0, removed: 0 });
  expect(counts(compareLines("", "a\nb"))).toEqual({ added: 2, removed: 0 });
});
it("folds long stretches without a change", () => {
  const a = Array.from({ length: 40 }, (_, i) => "line " + i), b = [...a];
  b[20] = "changed";
  const out = blocks(compareLines(a.join("\n"), b.join("\n")));
  expect(out.map(x => x.skipped?.length ?? -x.lines.length)).toEqual([17, -8, 16]);
});

it("compares pages with more lines than a call can have arguments", () => {
  const n = 150_000;
  expect(counts(compareLines("a\n".repeat(n), "b\n".repeat(n)))).toEqual({ added: n, removed: n });
  expect(counts(compareLines("same\n", "b\n".repeat(n) + "same\n"))).toEqual({ added: n, removed: 0 });
});
