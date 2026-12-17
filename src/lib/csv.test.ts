import { describe, expect, it } from "vitest";
import { compareCells, parseCsv } from "./csv";

describe("parseCsv", () => {
  it("handles quotes, commas and newlines", () => {
    expect(parseCsv('a,b\r\n"x, y","say ""hi"""\n"multi\nline",3\n')).toEqual([
      ["a", "b"],
      ["x, y", 'say "hi"'],
      ["multi\nline", "3"],
    ]);
  });
  it("keeps a last row without newline and caps rows", () => {
    expect(parseCsv("a\nb")).toEqual([["a"], ["b"]]);
    expect(parseCsv("1\n2\n3\n", 2)).toHaveLength(2);
  });
  it("sorts numbers numerically", () => {
    expect(["10", "9", "x", "1"].sort(compareCells)).toEqual(["1", "9", "10", "x"]);
  });
});
