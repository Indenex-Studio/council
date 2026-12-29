import { expect, it } from "vitest";
import { sample } from "./sample";
import { decisions, history, pictureState } from "./decisions";
import { beside, clampZoom, filterMedia, FIT, frameLength, mark, markText, stepFrame, usage, versions, zoomAt } from "./gallery";
import type { Media } from "./types";

const used = usage(sample), h = history(decisions(sample, []));
const markOf = (m: Media) => mark(pictureState(h, m));
const record = (id: string) => sample.records.find(r => r.id === id)!;

it("finds pictures by role, item, decision and words", () => {
  const ids = (f: Parameters<typeof filterMedia>[1]) => filterMedia(sample.media, f, used, markOf).map(m => m.id);
  expect(ids({ role: "game" })).toEqual(["m-iron"]);
  expect(ids({ item: "craft" })).toEqual(["m-knife-a", "m-knife-b"]);
  expect(ids({ mark: "changed" })).toEqual(["m-knife-a"]);
  expect(ids({ mark: "approve" })).toEqual([]);
  expect(ids({ text: "FOX dusk" })).toEqual(["m-fox"]);
});
it("names the scope next to a verdict", () => {
  const m = sample.media.find(m => m.id === "m-fang")!;
  const s = pictureState(history(decisions({ ...sample, decisions: [{ id: "x", verdict: "approve", scope: "concept", reason: "", media: { id: m.id, sha256: m.sha256 } }] }, [])), m);
  expect(markText(s)).toBe("Concept: approved");
});
it("says when art has nothing from the game beside it", () => {
  expect(beside(record("knife"), sample.media, used)).toMatchObject({ concept: [{ id: "m-knife-a" }, { id: "m-knife-b" }], game: [] });
  expect(beside(record("iron-knife"), sample.media, used).concept).toEqual([]);
});
it("orders versions and survives circles", () => {
  const [a, b] = ["m-knife-a", "m-knife-b"].map(id => sample.media.find(m => m.id === id)!);
  expect(versions(a, sample.media)).toEqual([a, b]);
  expect(versions(b, sample.media)).toEqual([a, b]);
  const circle = [{ ...a, compareWith: b.id }, b];
  expect(versions(circle[0], circle)).toHaveLength(2);
});
it("zooms around the pointer and keeps the picture on the stage", () => {
  const z = zoomAt(FIT, 2, 100, 50, 800, 400);
  expect(z).toEqual({ scale: 2, x: -100, y: -50 });
  expect(zoomAt(z, 0.01, 0, 0, 800, 400)).toEqual(FIT);
  expect(clampZoom({ scale: 2, x: 9999, y: -9999 }, 800, 400)).toEqual({ scale: 2, x: 400, y: -200 });
});
it("measures frames and steps by one", () => {
  expect(frameLength([0, 0.04])).toBeUndefined();
  expect(frameLength([0, 0.04, 0.08, 0.16, 0.2, 0.24, 0.32])).toBeCloseTo(0.04);
  expect(stepFrame(0.02, 0, 1, 0.04, 2)).toBeCloseTo(0.06);
  expect(stepFrame(0.06, 0.04, -1, 0.04, 2)).toBeCloseTo(0.02);
  expect(stepFrame(1, 0.04, 1, 0.04, 2)).toBeCloseTo(1.04);
  expect(stepFrame(1.99, undefined, 1, 0.04, 2)).toBeCloseTo(1.999);
});
