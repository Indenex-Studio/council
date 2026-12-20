// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import Settings from "../../views/Settings.svelte";
// desktop_fixture_is_read_only_redacted_and_sampled_once checks the exact
// serialized value against the production Rust adapter and in-memory SQLite.
import fixture from "../../../src-tauri/src/optimization/desktop.snapshot.json";
import routing from "../../../src-tauri/src/optimization/routing.snapshot.json";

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

it("shows the T208 model and shared account window until the original observation expires", async () => {
  ipc.mockResolvedValueOnce(routing);
  await refresh();
  expect(cells("Providers")).toEqual(["Codex", "Account 4", "fixture-codex", expect.stringMatching(/^37\.5%.*Fresh/s)]);
  expect(cells("Providers", 1)).toEqual(["Claude", "Account 5", "Unknown", "Not observed"]);
  expect(target.textContent).toContain("five-hour account usage");
  expect(target.innerHTML).not.toMatch(/private-|fixture-claude|requested_model/);
  flushSync(() => button("Project 12").click());
  expect(cells("Providers")[2]).toBe("fixture-codex");
  vi.advanceTimersByTime(routing.provider_expires_at_ms - Date.now() - 1);
  flushSync();
  expect(table("Providers")).not.toBeNull();
  vi.advanceTimersByTime(1);
  flushSync();
  expect(table("Providers")).toBeNull();
  expect(ipc.mock.calls).toEqual([["optimization_snapshot"]]);
});

it("rejects a delayed T208 reply at the account reset even while the capture is fresh", async () => {
  const reset = Date.now() + 150;
  ipc.mockImplementationOnce(async () => {
    vi.setSystemTime(reset);
    return { ...routing, provider_expires_at_ms: reset };
  });
  await refresh();
  expect(table("Providers")).toBeNull();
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

it.each([29_000, 30_000, 30_001])("bounds a delayed reply without telemetry by refresh start at %i ms", async delay => {
  let deliver!: () => void;
  ipc.mockReturnValueOnce(new Promise(resolve => {
    // Even if the backend stamps the response at completion, the request
    // started earlier. Unavailable telemetry supplies no additional bound.
    deliver = () => resolve({ ...fixture, captured_at_ms: Date.now(), devices: null });
  }));
  await refresh();
  vi.advanceTimersByTime(delay);
  deliver();
  await tick();
  flushSync();
  if (delay <= 30_000) {
    vi.advanceTimersByTime(30_000 - delay);
    flushSync();
    expect(table("Project summary")).not.toBeNull();
    vi.advanceTimersByTime(1);
    flushSync();
  }
  expect(table("Project summary")).toBeNull();
  expect(target.textContent).toContain("Snapshot expired");
  expect(ipc).toHaveBeenCalledTimes(1);
});

it.each([29_999, 30_001])("checks elapsed wall time when timers were suspended for %i ms", async delay => {
  ipc.mockImplementationOnce(async () => {
    // Advance wall time without running the pending timeout, as on resume.
    vi.setSystemTime(fixture.captured_at_ms + delay);
    return { ...fixture, captured_at_ms: Date.now(), devices: null };
  });
  await refresh();
  if (delay <= 30_000) {
    expect(table("Project summary")).not.toBeNull();
    vi.advanceTimersByTime(30_001 - delay);
    flushSync();
  }
  expect(table("Project summary")).toBeNull();
  expect(target.textContent).toContain("Snapshot expired");
  expect(ipc).toHaveBeenCalledTimes(1);
});

it("discards an expired reply even after a later manual refresh succeeds", async () => {
  let deliver!: () => void;
  ipc.mockReturnValueOnce(new Promise(resolve => {
    deliver = () => resolve({ ...fixture, captured_at_ms: Date.now(), devices: null });
  }));
  await refresh();
  vi.advanceTimersByTime(30_001);
  flushSync();
  expect(target.textContent).toContain("Snapshot expired");
  expect(ipc).toHaveBeenCalledTimes(1);
  ipc.mockResolvedValueOnce({ ...fixture, captured_at_ms: Date.now(), projects: [], devices: null });
  await refresh();
  expect(target.textContent).toContain("No project diagnostics reported");
  deliver();
  await tick();
  flushSync();
  expect(target.textContent).toContain("No project diagnostics reported");
  expect(table("Project summary")).toBeNull();
  expect(ipc).toHaveBeenCalledTimes(2);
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
