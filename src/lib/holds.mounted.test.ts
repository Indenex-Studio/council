// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import DispatchHolds from "./DispatchHolds.svelte";
import type { DispatchHold } from "./api.svelte";

vi.hoisted(() => { Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }); });
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));

const ipc = vi.mocked(invoke);
const target = document.createElement("main");
let view: ReturnType<typeof mount>;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
const button = (name: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim().startsWith(name))!;
const box = () => target.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
const writes = () => ipc.mock.calls.filter(([cmd]) => cmd !== "orchestration_holds");

const gone: DispatchHold = {
  hold: { project: "p1", id: "w1", row: 4, revision: "a".repeat(64), attempt: 2, phase: "uncertain", worker_generation: null },
  project_name: null, title: null, worker_status: null, next_action: "Start authorized thread 7",
  provider: "claude", account_id: "first", files: ["."],
};
const listed: DispatchHold = { ...gone, hold: { ...gone.hold, id: "w2", row: 5, phase: "launch_unknown", worker_generation: 0 },
  project_name: "Game", title: "Fix login", worker_status: "failed", files: ["src/a"] };
const page = (holds: DispatchHold[], next: number | null = null, total = holds.length) => ({ total, holds, next });

async function open(first: unknown) {
  ipc.mockReset().mockResolvedValue(first);
  document.body.append(target);
  view = mount(DispatchHolds, { target });
  await settle();
}
afterEach(async () => { await unmount(view); target.remove(); });

it("releases only the inspected hold, after explicit consent", async () => {
  await open(page([gone, listed]));
  expect(target.textContent).toContain("Unconfirmed cloud launches (2)");
  expect(button("Acknowledge")).toBeUndefined();
  button("Removed project · Worker 7").click();
  flushSync();
  for (const text of ["worker removed", "may still be running", "doesn't cancel or resend", "doesn't prove", "attempt 2", gone.hold.revision, "whole project"])
    expect(target.textContent).toContain(text);
  expect(button("Acknowledge").disabled).toBe(true);
  box().click();
  flushSync();
  // Consent belongs to one hold.
  button("Game · Fix login").click();
  flushSync();
  expect(box().checked).toBe(false);
  expect(writes()).toEqual([]);
  box().click();
  flushSync();
  ipc.mockResolvedValueOnce({}).mockResolvedValueOnce(page([gone]));
  button("Acknowledge").click();
  await settle();
  expect(writes()).toEqual([["orchestration_hold_acknowledge", { input: { hold: listed.hold, remote_may_continue: true } }]]);
  expect(target.textContent).toContain("Reservation released for Fix login in Game. Nothing was cancelled, resent or marked complete.");
  expect(target.textContent).toContain("(1)");
  expect(box()).toBeNull();
});

it("shows a stale refusal, reloads and requires a new inspection", async () => {
  await open(page([gone]));
  button("Removed project").click();
  flushSync();
  box().click();
  flushSync();
  ipc.mockRejectedValueOnce("This hold changed").mockResolvedValueOnce(page([{ ...gone, hold: { ...gone.hold, attempt: 3 } }]));
  button("Acknowledge").click();
  await settle();
  expect(target.querySelector('[role="alert"]')?.textContent).toContain("This hold changed");
  expect(target.textContent).not.toContain("Reservation released");
  expect(box()).toBeNull();
  button("Removed project").click();
  flushSync();
  expect(box().checked).toBe(false);
  expect(target.textContent).toContain("attempt 3");
  expect(writes()).toHaveLength(1);
});

it("pages through more holds than fit at once", async () => {
  await open(page([gone], 4, 2));
  ipc.mockResolvedValueOnce(page([listed], null, 2));
  button("Show more").click();
  await settle();
  expect(ipc.mock.calls.map(([, args]) => args)).toEqual([{ after: null }, { after: 4 }]);
  expect(button("Removed project")).toBeDefined();
  expect(button("Game")).toBeDefined();
  expect(button("Show more")).toBeUndefined();
});
