// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { sample } from "./sample";
const build = vi.hoisted(() => vi.fn());
let current = "r1";
vi.mock("./adapt", () => ({ buildSnapshot: build }));
vi.mock("../api.svelte", () => ({ onEvent: async () => () => {}, api: { designGet: async () => ({ enabled: true, current, revisions: [], entries: [] }) } }));
import { forgetStudio, memoryKey } from "./enabled.svelte";
import { Studio } from "./studio.svelte";
beforeEach(() => { localStorage.clear(); build.mockReset(); current = "r1"; });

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
it("opens again at once with what it had, and still looks for changes", async () => {
  const first = { ...sample, revision: "r1", problems: [] };
  build.mockResolvedValue(first);
  const before = new Studio("again");
  await before.load();
  before.close();
  const studio = new Studio("again");
  expect(studio.snapshot).toBe(first);
  expect(studio.loading).toBe(false);
  await studio.load();
  expect(build).toHaveBeenCalledTimes(1);
  // Another revision was imported meanwhile.
  current = "r2";
  build.mockResolvedValue({ ...first, revision: "r2" });
  await studio.load();
  expect(studio.snapshot?.revision).toBe("r2");
  studio.close();
  forgetStudio("again");
  expect(new Studio("again").snapshot).toBeNull();
});
it("reads files again that couldn't be read the last time", async () => {
  build.mockResolvedValue({ ...sample, revision: "r1", problems: [{ path: "a.json", reason: "Couldn't be read." }] });
  const studio = new Studio("damaged");
  await studio.load();
  studio.close();
  expect(new Studio("damaged").snapshot).toBeNull();
});
it("forgets drafts and the import folder of a deleted project", () => {
  new Studio("p").remember("importFolder", "/games/reedmere");
  expect(localStorage.getItem(memoryKey("p"))).toContain("reedmere");
  forgetStudio("p");
  expect(localStorage.getItem(memoryKey("p"))).toBeNull();
});
