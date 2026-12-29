import { expect, it } from "vitest";
import { clampZoom, clickScale, FIT, opening, zoomAt, zoomBox } from "./zoom";

it("zooms around the pointer and keeps the picture on the stage", () => {
  const z = zoomAt(FIT, 2, 100, 50, 800, 400);
  expect(z).toEqual({ scale: 2, x: -100, y: -50 });
  expect(zoomAt(z, 0.01, 0, 0, 800, 400)).toEqual(FIT);
  expect(clampZoom({ scale: 2, x: 9999, y: -9999 }, 800, 400)).toEqual({ scale: 2, x: 400, y: -200 });
});

it("only moves a picture as far as its own edges", () => {
  // A tall picture, shown 200 wide on a stage of 800: twice as large it still fits sideways.
  expect(clampZoom({ scale: 2, x: 300, y: 300 }, 800, 400, { width: 200, height: 400 })).toEqual({ scale: 2, x: 0, y: 200 });
});

it("opens large pictures whole and small ones at a readable size", () => {
  const stage = { width: 1600, height: 900 };
  expect(opening({ width: 3200, height: 1800 }, stage)).toEqual(stage);
  expect(opening({ width: 1500, height: 800 }, stage)).toEqual({ width: 1500, height: 800 });
  expect(opening({ width: 64, height: 64 }, stage)).toEqual({ width: 128, height: 128 });
  expect(opening({ width: 160, height: 90 }, stage, true)).toEqual(stage);
});

it("zooms a click to real pixels, or 2.5 times when those are no step up", () => {
  expect(clickScale({ width: 3200, height: 1800 }, { width: 800, height: 450 })).toBe(4);
  expect(clickScale({ width: 800, height: 450 }, { width: 800, height: 450 })).toBe(2.5);
});

it("finds the same point of the picture at any zoom", () => {
  const r = { x: 10, y: 20, width: 800, height: 400 };
  expect(zoomBox(FIT, r)).toEqual(r);
  const box = zoomBox(zoomAt(FIT, 2, 100, 50, 800, 400), r);
  // The pointer was at 5/8 across and down.
  expect((410 + 100 - box.x) / box.width).toBeCloseTo(0.625);
  expect((220 + 50 - box.y) / box.height).toBeCloseTo(0.625);
});
