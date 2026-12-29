import { beforeEach, expect, it, vi } from "vitest";
const media = vi.hoisted(() => vi.fn(async (..._: unknown[]) => "data:video/webm;base64,GkXfow=="));
vi.mock("../api.svelte", () => ({ api: { designMedia: media } }));
import conf from "../../../src-tauri/tauri.conf.json";
import { videoUrl } from "./media";

const made: Blob[] = [];
beforeEach(() => { made.length = 0; URL.createObjectURL = vi.fn(b => { made.push(b as Blob); return "blob:council/1"; }); });

it("gives a video an address that the window's security policy plays", async () => {
  const url = await videoUrl("p", "r", "clip.webm");
  expect(conf.app.security.csp["media-src"].split(" ")).toContain(new URL(url).protocol);
  expect(media).toHaveBeenCalledWith("p", "r", "clip.webm");
  expect(made[0].type).toBe("video/webm");
  expect([...new Uint8Array(await made[0].arrayBuffer())]).toEqual([0x1a, 0x45, 0xdf, 0xa3]);
});
