// @vitest-environment jsdom
// Studio is a modal dialog too, but it steps aside for the quick switcher and comes back after it.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../../App.svelte";
import { api } from "../api.svelte";
import { projects } from "../projects.svelte";
import { app } from "../state.svelte";

let shell: ReturnType<typeof mount>;
const studio = () => document.querySelector<HTMLDialogElement>('dialog[aria-label="Visual Studio"]');
async function settle() {
  flushSync();
  await tick();
  await tick();
}
async function press(key: string, init: KeyboardEventInit = {}) {
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
  await settle();
}

beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  HTMLElement.prototype.scrollTo = HTMLElement.prototype.scrollIntoView = vi.fn();
  // jsdom has no modal dialogs.
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  vi.spyOn(app, "load").mockResolvedValue();
  app.settings = await api.settingsGet();
  projects.list = await api.projectsList();
  await projects.loadWorkers();
  app.view = { kind: "project", id: "p1", section: "visuals" };
  shell = mount(App, { target: document.body });
  await settle();
});

afterEach(async () => {
  await unmount(shell);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  app.switcherOpen = false;
});

it("opens the quick switcher from Studio, and Escape brings Studio back", async () => {
  await vi.waitFor(() => expect(document.querySelector("main .tile .thumb")).toBeTruthy());
  document.querySelector<HTMLElement>("main .tile .thumb")!.click();
  await vi.waitFor(() => expect(studio()?.open).toBe(true));
  const inside = studio()!.querySelector<HTMLElement>('[aria-label="Close Visual Studio"]')!;
  inside.focus();
  await press("k", { ctrlKey: true });
  expect(app.switcherOpen).toBe(true);
  expect(studio()!.open).toBe(false);
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Search");
  await press("Escape");
  expect(app.switcherOpen).toBe(false);
  expect(studio()!.open).toBe(true);
  expect(document.activeElement).toBe(inside);
});
