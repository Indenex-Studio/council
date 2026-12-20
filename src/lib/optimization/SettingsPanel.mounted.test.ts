// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import Settings from "../../views/Settings.svelte";
// desktop_fixture_is_read_only_redacted_and_sampled_once checks the exact
// serialized value against the production Rust adapter and in-memory SQLite.
import fixture from "../../../src-tauri/src/optimization/desktop.snapshot.json";

vi.hoisted(() => { Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }); });
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));

const ipc = vi.mocked(invoke);
let view: ReturnType<typeof mount>;
let target: HTMLElement;
const button = (name: string) => [...target.querySelectorAll("button")]
  .find(b => b.textContent.trim().endsWith(name))!;
const table = (name: string) => target.querySelector<HTMLTableElement>('table[aria-label="' + name + '"]');
const cells = (name: string, row = 0) => Array.from(table(name)!.tBodies[0].rows[row].cells, cell => cell.textContent.trim());
async function refresh() {
  button("Refresh snapshot").click();
  await tick();
  flushSync();
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date", "setTimeout", "clearTimeout"] });
  vi.setSystemTime(fixture.captured_at_ms);
  ipc.mockReset().mockResolvedValue(fixture);
  localStorage.setItem("council.settingsTab", "optimization");
  target = document.createElement("main");
  document.body.append(target);
  view = mount(Settings, { target });
  flushSync();
});

afterEach(async () => {
  await unmount(view);
  target.remove();
  localStorage.removeItem("council.settingsTab");
  vi.useRealTimers();
});

it("renders exact desktop bridge observations only on request and expires without polling", async () => {
  expect(button("Optimization").getAttribute("aria-current")).toBe("page");
  expect(ipc).not.toHaveBeenCalled();
  await refresh();
  expect(ipc.mock.calls).toEqual([["optimization_snapshot"]]);
  expect(cells("Project summary")).toEqual(["Project 4165201354", "2", "1", "Unknown", "Unknown", "unknown"]);
  expect(cells("Project summary", 1).slice(0, 3)).toEqual(["Project 1876099868", "Unknown", "0"]);
  expect(cells("Device resources").slice(0, 5)).toEqual(["Local", "Unknown", "75%", "Unknown", "Unknown"]);
  expect(table("Providers")).toBeNull();
  expect(table("Scheduling advice")).toBeNull();
  expect(table("Recommendations")).toBeNull();
  expect(target.innerHTML).not.toMatch(/private-|project-4165201354|\/home\//);
  vi.advanceTimersByTime(30_001);
  flushSync();
  expect(table("Project summary")).toBeNull();
  expect(target.textContent).toContain("Snapshot expired");
  expect(ipc).toHaveBeenCalledTimes(1);
});

it("uses the older device timestamp and the same inclusive freshness boundary as Rust", async () => {
  ipc.mockResolvedValueOnce({
    ...fixture,
    devices: [{ ...fixture.devices[0], observed_at_ms: fixture.captured_at_ms - 29_000 }],
  });
  await refresh();
  vi.advanceTimersByTime(1_000);
  flushSync();
  expect(table("Device resources")).not.toBeNull();
  vi.advanceTimersByTime(1);
  flushSync();
  expect(table("Device resources")).toBeNull();
  expect(ipc).toHaveBeenCalledTimes(1);
});

it("drops prior data on an unavailable or failed refresh and redacts errors", async () => {
  await refresh();
  expect(table("Project summary")).not.toBeNull();
  ipc.mockResolvedValueOnce(null);
  await refresh();
  expect(table("Project summary")).toBeNull();
  expect(target.textContent).toContain("No optimization snapshot available");
  ipc.mockRejectedValueOnce(new Error("/home/private-owner/secret"));
  await refresh();
  expect(target.textContent).toContain("Couldn’t read");
  expect(target.innerHTML).not.toContain("private-owner");
  await refresh();
  expect(table("Project summary")).not.toBeNull();
  expect(ipc.mock.calls.every(([cmd]) => cmd === "optimization_snapshot")).toBe(true);
});

it("ignores late replies after leaving Settings and does not restore a cached sample", async () => {
  let deliver!: (value: typeof fixture) => void;
  ipc.mockReturnValueOnce(new Promise(resolve => { deliver = resolve; }));
  await refresh();
  expect(button("Reading…").disabled).toBe(true);
  flushSync(() => button("General").click());
  flushSync(() => button("Optimization").click());
  deliver(fixture);
  await tick();
  flushSync();
  expect(table("Project summary")).toBeNull();
  expect(ipc).toHaveBeenCalledTimes(1);
  await refresh();
  expect(table("Project summary")).not.toBeNull();
});
