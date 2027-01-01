import { beforeEach, expect, it, vi } from "vitest";
const media = vi.hoisted(() => vi.fn(async (..._: unknown[]) => "data:video/webm;base64,GkXfow=="));
const where = vi.hoisted(() => ({ inTauri: false }));
const player = vi.hoisted(() => vi.fn(async (b: Blob, _: string) => URL.createObjectURL(b)));
vi.mock("../api.svelte", () => ({ api: { designMedia: media }, playerUrl: player, get inTauri() { return where.inTauri; } }));
import conf from "../../../src-tauri/tauri.conf.json";
import { mediaUrl, videoUrl } from "./media";

const made: Blob[] = [];
beforeEach(() => { made.length = 0; URL.createObjectURL = vi.fn(b => { made.push(b as Blob); return "blob:council/1"; }); });

it("gives a video an address that the window's security policy plays", async () => {
  const url = await videoUrl("p", "r", "a b/clip.webm");
  expect(conf.app.security.csp["media-src"].split(" ")).toContain(new URL(url).protocol);
  expect(media).toHaveBeenCalledWith("p", "r", "a b/clip.webm");
  expect(player.mock.lastCall![1]).toBe("/design/p/r/a%20b%2Fclip.webm");
  expect(made[0].type).toBe("video/webm");
  expect([...new Uint8Array(await made[0].arrayBuffer())]).toEqual([0x1a, 0x45, 0xdf, 0xa3]);
});
it("gives the app an address for a picture, and a paired device its text", async () => {
  media.mockClear();
  expect(await mediaUrl("p", "r", "art/a.png")).toMatch(/^data:/);
  expect(media).toHaveBeenCalledTimes(1);
  where.inTauri = true;
  const url = await mediaUrl("p", "r", "art/Bell & rope #2.png");
  expect(url).toBe("council-visual://localhost/design/p/r/art%2FBell%20%26%20rope%20%232.png");
  expect(conf.app.security.csp["img-src"].split(" ")).toContain(new URL(url).protocol);
  expect(media).toHaveBeenCalledTimes(1);
});
