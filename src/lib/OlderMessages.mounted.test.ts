// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { SvelteMap } from "svelte/reactivity";
import OlderMessages from "./OlderMessages.svelte";

const scroller = document.createElement("div");
const box = { clientHeight: 600, scrollHeight: 5000 };
for (const k of ["clientHeight", "scrollHeight"] as const) Object.defineProperty(scroller, k, { get: () => box[k] });
const load = vi.fn();
const state = new SvelteMap<string, unknown>();
let component: ReturnType<typeof mount>;
const set = (key: string, value: unknown) => { state.set(key, value); flushSync(); };
const wheel = (deltaY: number, init = {}) => scroller.dispatchEvent(new WheelEvent("wheel", { deltaY, ...init }));
const scrollTo = (top: number) => { scroller.scrollTop = top; scroller.dispatchEvent(new Event("scroll")); };
function finger(type: string, clientY: number) {
  scroller.dispatchEvent(Object.assign(new Event(type), { touches: [{ clientY }] }));
}

beforeEach(() => {
  vi.useFakeTimers();
  Object.assign(box, { clientHeight: 600, scrollHeight: 5000 });
  scroller.scrollTop = 4400;
  state.set("loading", false);
  state.set("error", "");
  load.mockReset().mockImplementation(() => state.set("loading", true));
  document.body.append(scroller);
  component = mount(OlderMessages, { target: scroller, props: {
    scroller, load, get loading() { return state.get("loading") as boolean; }, get error() { return state.get("error"); },
  } });
  flushSync();
});
afterEach(async () => {
  await unmount(component);
  scroller.remove();
  vi.useRealTimers();
});

it("loads one page at a time when the wheel nears the top", () => {
  wheel(-100);
  expect(load).not.toHaveBeenCalled();
  scroller.scrollTop = 500;
  wheel(100);
  wheel(-100, { ctrlKey: true });
  expect(load).not.toHaveBeenCalled();
  wheel(-100);
  wheel(-100);
  expect(load).toHaveBeenCalledTimes(1);
  // The page arrived above, and the place was kept.
  scroller.scrollTop = 3500;
  set("loading", false);
  expect(load).toHaveBeenCalledTimes(1);
});

it("goes on when a page adds too little to scroll through", () => {
  scroller.scrollTop = 0;
  wheel(-100);
  scroller.scrollTop = 40;
  set("loading", false);
  expect(load).toHaveBeenCalledTimes(2);
});

it("waits for a scroll without a wheel to end", () => {
  scrollTo(300);
  vi.advanceTimersByTime(100);
  scrollTo(100);
  vi.advanceTimersByTime(100);
  expect(load).not.toHaveBeenCalled();
  vi.advanceTimersByTime(20);
  expect(load).toHaveBeenCalledTimes(1);
});

it("loads for a finger pulling down, not up", () => {
  scroller.scrollTop = 0;
  finger("touchstart", 300);
  finger("touchmove", 280);
  expect(load).not.toHaveBeenCalled();
  finger("touchmove", 290);
  expect(load).toHaveBeenCalledTimes(1);
});

it("remembers a scroll during another read", () => {
  set("loading", true);
  scroller.scrollTop = 0;
  wheel(-100);
  expect(load).not.toHaveBeenCalled();
  set("loading", false);
  expect(load).toHaveBeenCalledTimes(1);
});

it("does nothing by itself, while following a short chat, or offscreen", () => {
  scroller.scrollTop = 0;
  set("loading", true);
  set("loading", false);
  // A finished reply can shorten a chat that stays at its end.
  box.scrollHeight = 900;
  scrollTo(400);
  box.scrollHeight = 800;
  scrollTo(200);
  vi.advanceTimersByTime(1000);
  box.clientHeight = 0;
  wheel(-100);
  expect(load).not.toHaveBeenCalled();
});

it("leaves trying again after a failure to the button", () => {
  scroller.scrollTop = 0;
  wheel(-100);
  state.set("error", "offline");
  set("loading", false);
  wheel(-100);
  // The message about it can disappear by itself.
  set("error", null);
  wheel(-100);
  expect(load).toHaveBeenCalledTimes(1);
  scroller.querySelector("button")!.click();
  expect(load).toHaveBeenCalledTimes(2);
  set("loading", false);
  expect(load).toHaveBeenCalledTimes(2);
  wheel(-100);
  expect(load).toHaveBeenCalledTimes(3);
});

it("loads by itself again once another read succeeds", () => {
  scroller.scrollTop = 0;
  wheel(-100);
  state.set("error", "offline");
  set("loading", false);
  set("loading", true);
  state.set("error", null);
  set("loading", false);
  expect(load).toHaveBeenCalledTimes(1);
  wheel(-100);
  expect(load).toHaveBeenCalledTimes(2);
});
