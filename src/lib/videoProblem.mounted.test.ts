// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import VisualThumb from "./VisualThumb.svelte";

it.each([["video/mp4", true], ["video/quicktime", true], ["video/webm", false]])("names the missing package for %s: %s", async (mime, named) => {
  vi.stubGlobal("fetch", async () => new Response("x"));
  URL.createObjectURL = () => "blob:x";
  URL.revokeObjectURL = () => {};
  HTMLMediaElement.prototype.pause = () => {};
  const target = document.createElement("main");
  const view = mount(VisualThumb, { target, props: { id: "v", mime } });
  flushSync(() => target.querySelector("button")!.click());
  await vi.waitFor(() => expect(target.querySelector("video")).toBeTruthy());
  Object.defineProperty(target.querySelector("video")!, "error", { value: { code: 3, message: "Failed to decode frame" } });
  flushSync(() => target.querySelector("video")!.dispatchEvent(new Event("error")));
  expect(target.textContent).toContain("(Error 3: Failed to decode frame)");
  expect(target.textContent!.includes("gstreamer1.0-libav")).toBe(named);
  expect(target.textContent).toMatch(/played|decoded/);
  await unmount(view);
  vi.unstubAllGlobals();
});
