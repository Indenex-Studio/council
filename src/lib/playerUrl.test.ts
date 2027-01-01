import { afterEach, beforeEach, expect, it, vi } from "vitest";
import conf from "../../src-tauri/tauri.conf.json";

const invoke = vi.hoisted(() => vi.fn(async (..._: unknown[]) => "http://127.0.0.1:4321/key/v1"));
vi.mock("@tauri-apps/api/core", async original => ({ ...await original<object>(), invoke }));
beforeEach(() => { vi.resetModules(); invoke.mockClear(); URL.createObjectURL = () => "blob:council/1"; });
afterEach(() => vi.unstubAllGlobals());

const video = (bytes: number) => new Blob([new Uint8Array(bytes)], { type: "video/webm" });

it("plays a large video in the app from this computer's address, and a small one from memory", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const { playerUrl, VIDEO_IN_MEMORY } = await import("./api.svelte");
  expect(await playerUrl(video(VIDEO_IN_MEMORY), "/v1")).toBe("blob:council/1");
  expect(invoke).not.toHaveBeenCalled();
  const url = await playerUrl(video(VIDEO_IN_MEMORY + 1), "/v1");
  expect(invoke.mock.calls[0].slice(0, 2)).toEqual(["video_address", { path: "/v1" }]);
  expect(conf.app.security.csp["media-src"].split(" ")).toEqual(["blob:", new URL(url).origin.replace(/\d+$/, "*")]);
});
it("plays every video on a paired device from memory", async () => {
  vi.stubGlobal("window", {});
  const { playerUrl, VIDEO_IN_MEMORY } = await import("./api.svelte");
  expect(await playerUrl(video(VIDEO_IN_MEMORY + 1), "/v1")).toBe("blob:council/1");
  expect(invoke).not.toHaveBeenCalled();
});
