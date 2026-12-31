// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import SettingsPanel from "./SettingsPanel.svelte";
import { api } from "../api.svelte";
import { app } from "../state.svelte";
import { mockOverview } from "./mock";

const NOW = Date.UTC(2026, 11, 26, 23, 24);
let view: ReturnType<typeof mount>;
let target: HTMLElement;
const read = vi.spyOn(api, "optimizationSnapshot");
const rows = (table: string) => [...target.querySelectorAll(`table[aria-label="${table}"] tbody tr`)]
  .map((r) => [...r.children].map((c) => c.textContent!.replace(/\s+/g, " ").trim()));
const text = () => target.textContent!.replace(/\s+/g, " ");
async function settle() { for (let i = 0; i < 5; i++) await tick(); flushSync(); }
async function open() {
  view = mount(SettingsPanel, { target });
  await settle();
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date", "setInterval", "clearInterval"] });
  vi.setSystemTime(NOW);
  read.mockReset().mockImplementation(async () => mockOverview(Date.now()));
  target = document.body.appendChild(document.createElement("main"));
});
afterEach(async () => {
  await unmount(view);
  target.remove();
  vi.useRealTimers();
});

it("names every project and account and says what each queue waits for", async () => {
  await open();
  expect(rows("Projects")).toEqual([
    ["Council", "0", "0", "0", "Nothing left the queue"],
    ["Hearthwood", "6 5 in the cloud, 1 local 1 needs you 2 gone quiet", "4", "11", "7m"],
  ]);
  expect(text()).toContain("The project is at its limit of 6 parallel workers. T448, T449");
  expect(rows("Accounts").map((r) => [r[0].slice(2), r[1]])).toEqual([
    ["ChatGPT", "1 gpt-5.5-codex"],
    ["Claude", "2 2 × claude-opus-5-6"],
    ["Claude 2", "3 3 × claude-opus-5-6 (requested)"],
  ]);
  expect(rows("Accounts")[2][2]).toContain("No current reading");
  expect(text()).not.toContain("Unknown");
});

it("opens a project and a queued worker", async () => {
  await open();
  const click = (name: string) => [...target.querySelectorAll("button")].find((b) => b.textContent === name)!.click();
  click("Hearthwood");
  expect(app.view).toEqual({ kind: "project", id: "p1", section: "orchestration" });
  click("T450");
  expect(app.view).toEqual({ kind: "thread", id: "t450", projectId: "p1" });
});

it("says why a number is missing", async () => {
  const o = mockOverview(NOW);
  o.measured_from = null;
  Object.assign(o.computer, { supported: false, cpu_used_pct: null, memory_used_pct: null, slot_use: null });
  read.mockResolvedValue(o);
  await open();
  expect(rows("Projects")[0]).toEqual(["Council", "0", "0"]);
  expect(text()).toContain("no record of finished work yet");
  expect(text()).toContain("only on Linux");
  expect(text()).not.toMatch(/Unknown|null|NaN/);
});

it("refreshes by itself, keeps the last numbers when that fails, and stops when closed", async () => {
  await open();
  expect(read).toHaveBeenCalledTimes(1);
  read.mockRejectedValueOnce("the database is busy");
  vi.advanceTimersByTime(10_000);
  await settle();
  expect(text()).toContain("these numbers are old: the database is busy");
  expect(rows("Projects")).toHaveLength(2);
  vi.advanceTimersByTime(10_000);
  await settle();
  expect(text()).not.toContain("these numbers are old");
  expect(read).toHaveBeenCalledTimes(3);
  await unmount(view);
  vi.advanceTimersByTime(60_000);
  expect(read).toHaveBeenCalledTimes(3);
  view = mount(SettingsPanel, { target });
});

it("shows how often Codex is lost, by role and version, and what became of it", async () => {
  await open();
  expect(rows("Codex connection")).toEqual([
    ["Reviewersin the cloud", "0.3.1Codex 0.180.0", "24", "3 (13%)", "2 of 3"],
    ["Workersin the cloud", "0.3.1Codex 0.180.0", "9", "0", "None lost"],
    ["Reviewersin the cloud", "Earlier", "422", "111 (26%)", "38 of 111"],
    ["Workersin the cloud", "Earlier", "108", "3 (3%)", "1 of 3"],
  ]);
  expect(text()).toContain("Codex reported that its stream was lost, after 14m, with nothing heard for 11m. No answer yet.");
  [...target.querySelectorAll("button")].find((b) => b.textContent === "T440")!.click();
  expect(app.view).toEqual({ kind: "thread", id: "t440", projectId: "p1" });
});
