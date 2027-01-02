// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import VisualThumb from "./VisualThumb.svelte";

vi.mock("./api.svelte", async (original) => ({
  ...await original<typeof import("./api.svelte")>(), visualUrl: (id: string) => "/full/" + id, previewUrl: (id: string) => "/small/" + id,
}));

it.each([[260, "/small/v"], [420, "/full/v"]])("a card %s wide loads %s", async (size, src) => {
  const target = document.createElement("main");
  const view = mount(VisualThumb, { target, props: { id: "v", mime: "image/png", size } });
  flushSync();
  expect(target.querySelector("img")!.getAttribute("src")).toBe(src);
  await unmount(view);
});
