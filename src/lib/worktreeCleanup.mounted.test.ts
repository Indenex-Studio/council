// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import { api, type WorktreeSurvey } from "./api.svelte";
import WorktreeCleanup from "./WorktreeCleanup.svelte";

const root = document.createElement("main");
let view: ReturnType<typeof mount>;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); await tick(); };
const button = (name: RegExp, within: Element = root) => [...within.querySelectorAll("button")].find(b => name.test(b.textContent.trim()))!;
const none: WorktreeSurvey = { phase: "", done: 0, total: 0, rows: [], unknown: 0, removed: 0, freed: 0, error: null };
const row = (id: string, bytes: number, keep: WorktreeSurvey["rows"][number]["keep"] = null) => ({ id, number: 1, title: id, project: "P", done: id !== "small", bytes, keep });

beforeEach(async () => {
  document.body.append(root);
  vi.spyOn(api, "worktreesFound").mockResolvedValue(none);
  vi.spyOn(api, "worktreesLook").mockResolvedValue({ ...none, phase: "looked", done: 3, total: 3, rows: [row("big", 2e9), row("small", 5e6), row("rain", 0, { key: "waiting", why: "waits for you" })] });
  view = mount(WorktreeCleanup, { target: root });
  await settle();
});
afterEach(async () => {
  await unmount(view);
  root.remove();
  vi.restoreAllMocks();
});

it("removes only what was left ticked, and only after a yes", async () => {
  const remove = vi.spyOn(api, "worktreesRemove").mockResolvedValue({ ...none, phase: "removed", removed: 1, freed: 2e9 });
  button(/^Look/).click();
  await settle();
  expect(root.querySelectorAll("input[type=checkbox]")).toHaveLength(2);
  expect(root.textContent).toContain("Waiting for your answer: 1");
  expect(root.textContent).toContain("One worker isn't marked done");
  expect(root.textContent).toContain("P, not done");
  root.querySelectorAll<HTMLInputElement>("input[type=checkbox]")[1].click();
  await settle();

  button(/^Remove 1 folder \(2\.0 GB\)/).click();
  await settle();
  button(/^Cancel$/, document.querySelector("dialog.ask")!).click();
  await settle();
  expect(remove).not.toHaveBeenCalled();

  button(/^Remove 1 folder/).click();
  await settle();
  button(/^Remove$/, document.querySelector("dialog.ask")!).click();
  await settle();
  expect(remove).toHaveBeenCalledExactlyOnceWith(["big"]);
  expect(root.textContent).toContain("Removed 1 folder, which freed about 2.0 GB");
});
