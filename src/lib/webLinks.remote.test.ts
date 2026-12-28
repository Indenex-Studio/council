// @vitest-environment jsdom
// Links in messages on a paired device: they open there, and Council's computer isn't asked.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import Markdown from "./Markdown.svelte";
import { api, isRemote } from "./api.svelte";
import { app } from "./state.svelte";
import { NOT_A_WEB_LINK } from "./webLink";

vi.hoisted(() => { vi.stubEnv("DEV", false); });

const target = document.createElement("main");
const windowOpen = vi.fn(() => null);
const fetch = vi.fn(async () => { throw new Error("unexpected network"); });
let shown: ReturnType<typeof mount> | undefined;
const show = (text: string) => {
  shown = mount(Markdown, { target, props: { text } });
  flushSync();
};

beforeEach(() => {
  document.body.append(target);
  windowOpen.mockClear();
  fetch.mockClear();
  vi.stubGlobal("open", windowOpen);
  vi.stubGlobal("fetch", fetch);
});
afterEach(async () => {
  if (shown) await unmount(shown);
  shown = undefined;
  app.error = null;
  vi.unstubAllGlobals();
});

it("opens a new tab on this device, cut off from Council's page", () => {
  expect(isRemote).toBe(true);
  show("https://example.com/a?b=1#c");
  expect(windowOpen).not.toHaveBeenCalled();
  for (const [type, button] of [["click", 0], ["auxclick", 1]] as const) {
    windowOpen.mockClear();
    const followed = target.querySelector("a")!.dispatchEvent(new MouseEvent(type, { button, detail: 1, bubbles: true, cancelable: true }));
    expect(followed).toBe(false);
    // Already open when the event returns, or the browser would block it as a pop-up.
    expect(windowOpen.mock.calls).toEqual([["https://example.com/a?b=1#c", "_blank", "noopener,noreferrer"]]);
  }
  expect(fetch).not.toHaveBeenCalled();
  expect(app.error).toBeNull();
});

it("refuses anything but a plain web address", async () => {
  show("[x](https://user:pw@example.com/)");
  target.querySelector("a")!.click();
  await vi.waitFor(() => expect(app.error).toBe(NOT_A_WEB_LINK));
  for (const bad of ["javascript:alert(1)", "file:///etc/passwd", "https:///x"])
    await expect(api.openWebLink(bad)).rejects.toBe(NOT_A_WEB_LINK);
  expect(windowOpen).not.toHaveBeenCalled();
  expect(fetch).not.toHaveBeenCalled();
});
