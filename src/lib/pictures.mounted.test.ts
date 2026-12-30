// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import VisualThumb from "./VisualThumb.svelte";
import ZoomImage from "./ZoomImage.svelte";

let pages: ReturnType<typeof mount>[] = [];
let chat: HTMLElement;
const $ = <T extends HTMLElement = HTMLElement>(css: string) => document.querySelector<T>(css);
const settle = async () => { flushSync(); await tick(); };
const picture = () => $(".lightbox img")?.getAttribute("src");
const count = () => $(".lightbox .count")?.textContent;

beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  vi.spyOn(HTMLElement.prototype, "clientHeight", "get").mockReturnValue(500);
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 1000, 500));
  vi.spyOn(HTMLElement.prototype, "setPointerCapture").mockImplementation(() => {});
  // jsdom gives nothing in a closed dialog the keyboard, and has no showModal to open one.
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  // It has no layout either to find an element by its place.
  Object.assign(document, { elementFromPoint: () => null });
  chat = document.body.appendChild(document.createElement("div"));
  chat.dataset.pictures = "";
  const other = document.body.appendChild(document.createElement("div"));
  pages = [
    mount(ZoomImage, { target: chat, props: { src: "a.png", alt: "First" } }),
    mount(VisualThumb, { target: chat, props: { id: "clip", mime: "video/mp4", caption: "Clip" } }),
    mount(ZoomImage, { target: chat, props: { src: "b.png", alt: "Second" } }),
    mount(ZoomImage, { target: chat, props: { src: "c.png", alt: "Third" } }),
    mount(ZoomImage, { target: other, props: { src: "elsewhere.png", alt: "Elsewhere" } }),
  ];
  await settle();
});
afterEach(async () => { delete (HTMLDialogElement.prototype as Partial<HTMLDialogElement>).showModal; for (const p of pages) await unmount(p); vi.restoreAllMocks(); vi.unstubAllGlobals(); document.body.innerHTML = ""; });

async function loaded() {
  const img = $(".lightbox img")!;
  Object.defineProperties(img, { naturalWidth: { value: 4000 }, naturalHeight: { value: 2000 } });
  img.dispatchEvent(new Event("load"));
  await settle();
}
async function open(alt: string) {
  $(`button[aria-label="Open full size: ${alt}"]`)!.click();
  await settle();
  await loaded();
}
async function key(name: string) {
  (document.activeElement?.closest(".lightbox") ? document.activeElement : $(".lightbox"))!.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));
  await settle();
}
function send(type: string, x: number, y: number, init: PointerEventInit = {}) {
  $(".lightbox .stage")!.dispatchEvent(new PointerEvent(type, { clientX: x, clientY: y, pointerId: 1, pointerType: "touch", bubbles: true, cancelable: true, ...init }));
  flushSync();
}
async function swipe(dx: number, dy = 0, init: PointerEventInit = {}, end = "pointerup") {
  send("pointerdown", 500, 250, init);
  send("pointermove", 500 + dx / 2, 250 + dy / 2, init);
  send("pointermove", 500 + dx, 250 + dy, init);
  send(end, 500 + dx, 250 + dy, init);
  await settle();
}

it("moves through the chat's pictures with the arrow keys, past a video, and stops at both ends", async () => {
  await open("Second");
  expect([picture(), count()]).toEqual(["b.png", "2 of 3"]);
  await key("ArrowRight");
  expect([picture(), count()]).toEqual(["c.png", "3 of 3"]);
  await key("ArrowRight");
  expect(picture()).toBe("c.png");
  await key("ArrowLeft");
  await key("ArrowLeft");
  await key("ArrowLeft");
  expect([picture(), count()]).toEqual(["a.png", "1 of 3"]);
});

it("moves a zoomed picture with the arrow keys instead, and opens the next one whole", async () => {
  await open("First");
  await key("+");
  await key("ArrowRight");
  expect(picture()).toBe("a.png");
  expect($(".lightbox img")!.style.transform).toContain("translate(-60px");
  await key("0");
  await key("ArrowRight");
  await loaded();
  expect([picture(), $(".lightbox .level")!.textContent, $(".lightbox img")!.style.width]).toEqual(["b.png", "Fit", "1000px"]);
});

it("keeps the keyboard when the zoom buttons switch off for the next picture", async () => {
  await open("First");
  $<HTMLButtonElement>('.lightbox [aria-label="Zoom in"]')!.focus();
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Zoom in");
  await key("ArrowRight");
  expect(picture()).toBe("b.png");
  expect(document.activeElement).toBe($(".lightbox"));
});

it("changes the picture with a swipe, but not with a mouse drag, a short, upright or broken-off one", async () => {
  await open("Second");
  await swipe(-120);
  expect(picture()).toBe("c.png");
  await loaded();
  await swipe(120);
  expect(picture()).toBe("b.png");
  await loaded();
  await swipe(-30);
  await swipe(-80, 200);
  await swipe(-120, 0, { pointerType: "mouse" });
  await swipe(-120, 0, {}, "pointercancel");
  expect(picture()).toBe("b.png");
  expect($(".lightbox img")!.style.transform).toMatch(/translate\(0px(, 0px)?\)$/);
});

it("takes two fingers as a pinch, and a drag on a zoomed picture as moving it", async () => {
  await open("Second");
  send("pointerdown", 500, 250);
  send("pointermove", 440, 250);
  send("pointerdown", 600, 250, { pointerId: 2 });
  send("pointermove", 700, 250, { pointerId: 2 });
  send("pointerup", 700, 250, { pointerId: 2 });
  send("pointermove", 300, 250);
  send("pointerup", 300, 250);
  await settle();
  expect(picture()).toBe("b.png");
  expect($(".lightbox .level")!.textContent).not.toBe("Fit");
  await swipe(-200);
  expect(picture()).toBe("b.png");
});

it("keeps fingers and the wheel from the chat behind it", async () => {
  await open("First");
  const seen = vi.fn();
  for (const type of ["touchstart", "touchmove", "wheel"]) {
    chat.addEventListener(type, seen);
    $(".lightbox .stage")!.dispatchEvent(new Event(type, { bubbles: true, cancelable: true }));
  }
  expect(seen).not.toHaveBeenCalled();
});

it("shows no buttons for a picture that is alone", async () => {
  await open("Elsewhere");
  expect(count()).toBeUndefined();
  await key("ArrowRight");
  await swipe(-200);
  expect(picture()).toBe("elsewhere.png");
});

/** Everything that zooms a picture, tried on one that isn't there. */
async function tryToZoom() {
  const box = $(".lightbox .stage")!;
  send("pointerdown", 500, 250);
  send("pointerup", 500, 250);
  box.dispatchEvent(new MouseEvent("click", { clientX: 500, clientY: 250, bubbles: true, cancelable: true }));
  box.dispatchEvent(new WheelEvent("wheel", { clientX: 500, clientY: 250, deltaY: -60, bubbles: true, cancelable: true }));
  await key("+");
  expect($(".lightbox .level")!.textContent).toBe("Fit");
}

it("doesn't zoom a picture that can't be shown, so the keys and swipes still pass it", async () => {
  await open("First");
  await key("ArrowRight");
  $(".lightbox img")!.dispatchEvent(new Event("error"));
  await settle();
  expect($(".lightbox [role=alert]")).not.toBeNull();
  await tryToZoom();
  await key("ArrowRight");
  expect(picture()).toBe("c.png");
  await key("ArrowLeft");
  $(".lightbox img")!.dispatchEvent(new Event("error"));
  await settle();
  await tryToZoom();
  await swipe(120);
  expect(picture()).toBe("a.png");
});

it("doesn't zoom a picture that is still loading, and shows it whole when it comes", async () => {
  await open("First");
  await key("ArrowRight");
  await tryToZoom();
  await loaded();
  expect([picture(), $(".lightbox .level")!.textContent, $(".lightbox img")!.style.width]).toEqual(["b.png", "Fit", "1000px"]);
  await key("ArrowRight");
  await tryToZoom();
  await swipe(120);
  expect(picture()).toBe("b.png");
});
