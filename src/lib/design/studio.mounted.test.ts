// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { sample } from "./sample";
const build = vi.hoisted(() => vi.fn());
vi.mock("./adapt", () => ({ buildSnapshot: build }));
vi.mock("../api.svelte", () => ({ onEvent: async () => () => {}, api: { designGet: async () => ({ enabled: true, current: "r1", revisions: [], entries: [] }) } }));
import { forgetStudio, memoryKey } from "./enabled.svelte";
import { Studio } from "./studio.svelte";
beforeEach(() => { localStorage.clear(); build.mockReset(); });

it("reads repaired files again, even when another load overtakes the one that asked", async () => {
  const broken = { ...sample, revision: "r1", pages: [] }, repaired = { ...sample, revision: "r1" };
  const studio = new Studio("p");
  build.mockResolvedValue(broken);
  await studio.load();
  await studio.load();
  expect(build).toHaveBeenCalledTimes(1);
  build.mockResolvedValue(repaired);
  await Promise.all([studio.load(true), studio.load()]);
  expect(studio.snapshot).toBe(repaired);
});
it("forgets drafts and the import folder of a deleted project", () => {
  new Studio("p").remember("importFolder", "/games/reedmere");
  expect(localStorage.getItem(memoryKey("p"))).toContain("reedmere");
  forgetStudio("p");
  expect(localStorage.getItem(memoryKey("p"))).toBeNull();
});
