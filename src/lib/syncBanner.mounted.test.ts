// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import SyncBanner from "./SyncBanner.svelte";
import type { BackupStatus } from "./api.svelte";

vi.hoisted(() => Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }));
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));
const ask = vi.hoisted(() => vi.fn());
vi.mock("./ask", () => ({ ask }));

let status: BackupStatus;
let resolved: boolean[];
let banner: ReturnType<typeof mount> | undefined;
const holds = (threads: number, entries: number) => ({ projects: 1, chats: 1, threads, entries });

beforeEach(() => {
  resolved = [];
  ask.mockReset();
  status = {
    state: { last_at: null, last_commit: null, last_error: null, skipped: [], files: 0, bytes: 0, restored_from: null },
    running: false, repo: "me/backup", hours: 24, media: true, sync: true, device: "desk", device_name: "",
  };
  vi.mocked(invoke).mockImplementation(async (cmd, args) => {
    if (cmd === "sync_resolve") resolved.push((args as { keepMine: boolean }).keepMine);
    else return structuredClone(status);
  });
});
afterEach(async () => {
  if (banner) await unmount(banner);
  banner = undefined;
  document.body.innerHTML = "";
});
async function show() {
  banner = mount(SyncBanner, { target: document.body });
  await vi.waitFor(() => { flushSync(); expect(document.querySelector(".sync")).not.toBeNull(); });
}
const button = (text: string) => [...document.querySelectorAll("button")].find(b => b.textContent === text)!;

it("says when backups don't work, until dismissed", async () => {
  status.problem = "Council's data has never been backed up from this computer.";
  await show();
  expect(document.querySelector("[role=alert]")!.textContent).toContain(status.problem);
  document.querySelector<HTMLButtonElement>("[aria-label=Dismiss]")!.click();
  flushSync();
  expect(document.querySelector(".sync")).toBeNull();
});

it("recommends the fuller side and asks before taking the much smaller one", async () => {
  status.state.conflict = { commit: "abc", message: "Backup from laptop", first: true, there: holds(1, 3), here: holds(3335, 190000), much_less: true };
  await show();
  expect(document.body.textContent).toContain(`This computer holds 1 project, ${(3335).toLocaleString()} workers and ${(190000).toLocaleString()} messages`);
  expect(button("Replace it with this computer's").classList).toContain("primary");
  expect(button("Use the backup").classList).not.toContain("primary");
  ask.mockResolvedValue(false);
  button("Use the backup").click();
  await vi.waitFor(() => expect(ask).toHaveBeenCalledOnce());
  await Promise.resolve();
  expect(resolved).toEqual([]);
  button("Replace it with this computer's").click();
  await vi.waitFor(() => expect(resolved).toEqual([true]));
  expect(ask).toHaveBeenCalledOnce();
});

it("takes an ordinary newer backup without another question", async () => {
  status.state.conflict = { commit: "abc", message: "Backup from laptop", first: false, there: holds(9, 900), here: holds(8, 800), much_less: false };
  await show();
  expect(button("Use the other computer's").classList).toContain("primary");
  button("Use the other computer's").click();
  await vi.waitFor(() => expect(resolved).toEqual([false]));
  expect(ask).not.toHaveBeenCalled();
});

it("doesn't recommend a backup it knows nothing about", async () => {
  status.state.conflict = { commit: "abc", message: "Backup from laptop", first: true, there: null, here: holds(20, 1000), much_less: false };
  await show();
  expect(button("Use the backup").classList).not.toContain("primary");
  ask.mockResolvedValue(true);
  button("Use the backup").click();
  await vi.waitFor(() => expect(resolved).toEqual([false]));
  expect(ask.mock.calls[0][1].detail).toContain("an unknown amount");
});
