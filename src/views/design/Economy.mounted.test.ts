// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import type { Project } from "../../lib/api.svelte";
import { sample } from "../../lib/design/sample";
import { DEFAULTS } from "../../lib/design/economy";
import { Studio } from "../../lib/design/studio.svelte";
import type { Entry, Snapshot } from "../../lib/design/types";
import Economy from "./Economy.svelte";

vi.hoisted(() => Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }));
vi.mock("@tauri-apps/api/core", async original => ({ ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn() }));

const target = document.createElement("main");
const text = () => target.textContent!.replace(/\s+/g, " ");
const button = (name: string) => [...target.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") ?? b.textContent!).trim().startsWith(name))!;
const input = (label: string) => document.getElementById([...target.querySelectorAll("label")].find(l => l.textContent!.startsWith(label))!.htmlFor) as HTMLInputElement;
const type = (label: string, value: string) => { const el = input(label); el.value = value; el.dispatchEvent(new Event("input", { bubbles: true })); flushSync(); };
const click = (name: string) => { button(name).click(); flushSync(); };
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
let mounted: ReturnType<typeof mount> | null, studio: Studio;
const open = (snapshot: Partial<Snapshot> = {}) => {
  studio = new Studio("p");
  studio.snapshot = { ...sample, economy: undefined, ...snapshot };
  mounted = mount(Economy, { target, props: { studio, project: { id: "p", name: "Print" } as Project } });
  flushSync();
};
const close = () => { if (mounted) void unmount(mounted); mounted = null; };
beforeEach(() => {
  localStorage.clear();
  document.body.append(target);
  vi.mocked(invoke).mockReset().mockImplementation(async (cmd, args) => {
    if (cmd !== "design_entry_save") return null;
    const { entry } = args as { entry: Entry };
    return { ...entry, id: entry.id ?? "s" + vi.mocked(invoke).mock.calls.length, by: "You", created_at: 1, updated_at: 1 };
  });
});
afterEach(() => { close(); target.replaceChildren(); target.remove(); });

it("shows at once that displaced sales make the fee remove less", () => {
  open();
  expect(text()).toContain("These fees remove less coin than the stalls did");
  expect(text()).toContain("400c less is destroyed each week than before");
  expect(text()).toContain("One order pays 5c. It replaces 2 sales of 100c that each destroyed 3c, so 6c in all.");
  expect(text()).toContain("It starts with invented sample values.");
  expect(text()).toContain("A surplus alone doesn't prove inflation");
  expect(text()).toContain("Staple pricesNot available:");
  expect(text()).toContain("Players online at the same timeNot available:");
  expect(target.querySelectorAll(".sizes tbody tr")).toHaveLength(6);
});

it("recalculates for a scenario and an entered number, and refunds sponsors who don't fit", () => {
  open();
  click("No uptake");
  expect(text()).toContain("Nobody pays the new fees here");
  click("Too many sponsors");
  expect(text()).toContain("120 sponsors ask for 30 places in 4 weeks.");
  expect(text()).toContain("The other 90 get their whole payment back");
  click("Sales displaced");
  type("Fee for one shared order", "8");
  expect(text()).toContain("Why a fee can remove less coin");
  expect(text()).toContain("The new fees destroy 800c more a week.");
  // A step on the way to 2.05 stays as typed.
  type("Stall fee", "2.0");
  expect(input("Stall fee").value).toBe("2.0");
});

it("explains a wrong number, keeps the last result and doesn't remember it", () => {
  open();
  type("Orders per 100 players", "");
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("Orders per 100 players: enter a whole number from 0 to 10,000.");
  expect(input("Orders per 100 players").getAttribute("aria-invalid")).toBe("true");
  expect(text()).toContain("400c less is destroyed");
  expect(button("Save").disabled).toBe(true);
  close();
  open();
  expect(input("Orders per 100 players").value).toBe("40");
});

it("offers the flows as a table", () => {
  open();
  click("Table");
  const row = [...target.querySelectorAll("tr")].find(r => r.textContent!.includes("Buyers pay makers"))!;
  expect(row.textContent).toContain("Paid between players");
  expect(text()).toContain("Made minus destroyed");
});

it("saves versions, runs one again, compares and deletes", async () => {
  open();
  click("Save"); await settle();
  click("Busy");
  type("Fee for one auction", "11");
  const name = target.querySelector<HTMLInputElement>('[aria-label="Name of the scenario"]')!;
  name.value = "Sales displaced"; name.dispatchEvent(new Event("input", { bubbles: true })); flushSync();
  click("Save"); await settle();
  const saved = studio.entries("preset");
  expect(saved.map(e => e.data)).toMatchObject([{ tool: "economy", version: 1, value: { take: 2, assumptions: { lotFee: 11 } } }, { value: { take: 1, assumptions: DEFAULTS } }]);
  click("Run Sales displaced, version 1 again");
  expect(text()).toContain("gives the same result as when it was saved");
  expect(input("Fee for one auction").value).toBe("9");
  const first = target.querySelector<HTMLSelectElement>('[aria-label="Second scenario"]')!;
  first.value = saved[0].id; first.dispatchEvent(new Event("change", { bubbles: true })); flushSync();
  expect(text()).toMatch(/Fee for one auction911/);
  click("Delete Sales displaced, version 2"); await settle();
  expect(studio.entries("preset")).toHaveLength(2);
  [...document.querySelectorAll<HTMLButtonElement>("dialog.ask button")].at(-1)!.click(); await settle();
  expect(studio.entries("preset")).toHaveLength(1);
});

it("says so when a save fails", async () => {
  open();
  vi.mocked(invoke).mockRejectedValue("The disk is full.");
  click("Save"); await settle();
  expect(text()).toContain("The disk is full.");
});

it("checks the simulator against results from the files", () => {
  const rows = [{ logins: 100, mix: "mixed", scenario: "calm", mint_c: 4_920, net_c: 1_020 }, { logins: 100, mix: "mixed", scenario: "wild", mint_c: 1, net_c: 1 }];
  open({ economy: { rows } });
  expect(text()).toContain("The files don't include the assumptions behind them.");
  click("No uptake");
  const check = target.querySelector<HTMLSelectElement>(".tools label select")!;
  check.value = "calm"; check.dispatchEvent(new Event("change", { bubbles: true })); flushSync();
  click("Check the simulator");
  expect(text()).toContain("1 of 2 rows match exactly.");
  expect(text()).toContain("1 weren't checked");
  type("Fee for one auction", "10");
  expect(text()).toContain("The assumptions changed since the last check.");
});

it("starts with the assumptions from the files", () => {
  open({ economy: { rows: [], assumptions: { orderFee: 7, nonsense: 1 } } as never });
  expect(input("Fee for one shared order").value).toBe("7");
  expect(text()).toContain("The files filled in 1 of ");
});
