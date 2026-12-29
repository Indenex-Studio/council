// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import ZoomImage from "./ZoomImage.svelte";
import { closeTopLayer } from "./layers";

let page: ReturnType<typeof mount>;
const $ = <T extends HTMLElement = HTMLElement>(css: string) => document.querySelector<T>(css);
const level = () => $(".lightbox .level")!.textContent;
const settle = async () => { flushSync(); await tick(); };
let clock = 0;
beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  // The window is 1000 by 500 and the picture 4000 by 2000, so it opens at a quarter of its size.
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(500);
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 1000, 500));
  vi.spyOn(HTMLElement.prototype, "setPointerCapture").mockImplementation(() => {});
  page = mount(ZoomImage, { target: document.body, props: { src: "a.png", alt: "Map" } });
  await settle();
});
afterEach(async () => { await unmount(page); vi.restoreAllMocks(); vi.unstubAllGlobals(); document.body.innerHTML = ""; });

async function open(width = 4000, height = 2000) {
  $(".zoomable")!.click();
  await settle();
  const img = $(".lightbox img")!;
  Object.defineProperties(img, { naturalWidth: { value: width }, naturalHeight: { value: height } });
  img.dispatchEvent(new Event("load"));
  await settle();
  return img;
}
/** `after` milliseconds since the last press or scroll. */
function send(type: string, x: number, y: number, init: object = {}, after = 1000) {
  const Kind = type === "wheel" ? WheelEvent : type === "click" ? MouseEvent : PointerEvent;
  const e = new Kind(type, { clientX: x, clientY: y, bubbles: true, cancelable: true, ...init });
  Object.defineProperty(e, "timeStamp", { value: clock += after });
  $(".lightbox .stage")!.dispatchEvent(e);
  flushSync();
}
function press(x: number, y: number, after = 1000) { send("pointerdown", x, y, {}, after); send("pointerup", x, y, {}, 0); send("click", x, y, {}, 0); }

it("opens whole, and a click zooms to real pixels where it was clicked, then back", async () => {
  const img = await open();
  expect([img.style.width, img.style.height, level()]).toEqual(["1000px", "500px", "Fit"]);
  press(600, 250);
  expect([img.style.width, level()]).toEqual(["4000px", "4.0×"]);
  expect(img.style.transform).toMatch(/translate\(-300px(, 0px)?\)$/);
  // The second half of a double click changes nothing.
  press(600, 250, 100);
  expect(level()).toBe("4.0×");
  press(600, 250);
  expect(level()).toBe("Fit");
});

it("scrolls in and out, and a drag moves the picture without counting as a click", async () => {
  const img = await open();
  send("wheel", 500, 250, { deltaY: -60 });
  send("wheel", 500, 250, { deltaY: -60 }, 20);
  expect(parseFloat(img.style.width)).toBeGreaterThan(1500);
  const before = level();
  send("pointerdown", 500, 250);
  send("pointermove", 450, 250);
  expect(img.style.transform).toMatch(/translate\(-50px(, 0px)?\)$/);
  send("pointerup", 450, 250);
  send("click", 450, 250);
  expect(level()).toBe(before);
  for (let i = 0; i < 5; i++) send("wheel", 500, 250, { deltaY: 60 }, 20);
  expect(level()).toBe("Fit");
});

it("closes on a click beside the picture, and on Escape", async () => {
  await open(200, 200);
  press(500, 250);
  expect(level()).toBe("2.5×");
  press(20, 20);
  await settle();
  expect($(".lightbox")).toBeNull();
  await open();
  expect(closeTopLayer(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }))).toBe(true);
  await settle();
  expect($(".lightbox")).toBeNull();
  expect(document.activeElement).toBe($(".zoomable"));
});
