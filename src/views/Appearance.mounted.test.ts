// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import Appearance from "./Appearance.svelte";
import { app, applyCurrentAppearance } from "../lib/state.svelte";
import { api, type Settings } from "../lib/api.svelte";
import { projects } from "../lib/projects.svelte";
import { resolvePreferences } from "../lib/ui131/preferences";

let view: ReturnType<typeof mount>;
let saved: Settings;
const write = vi.spyOn(api, "settingsSet");
const root = document.documentElement;
const token = (key: string) => root.style.getPropertyValue("--" + key);
function button(name: string) {
  return [...document.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") || b.textContent).includes(name))!;
}
async function change(control: string, value: string) {
  const input = document.querySelector<HTMLInputElement | HTMLSelectElement>(control)!;
  input.value = value;
  input.dispatchEvent(new Event(input.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  await tick();
}

beforeEach(async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  saved = { ...await api.settingsGet(), theme: "linen-cream", font: "lexend", text_size: 16,
    ui_preferences: { version: 1, preset: "open" } };
  app.settings = saved;
  app.view = { kind: "settings" };
  projects.list = [{ id: "p1", name: "Print" }] as typeof projects.list;
  await api.settingsSet(saved);
  write.mockClear();
  view = mount(Appearance, { target: document.body });
  await tick();
});

afterEach(async () => {
  await unmount(view);
  vi.unstubAllGlobals();
});

it("reads without saving, previews Open, discards and restores the saved size", async () => {
  expect(token("text-weight")).toBe("550");
  expect(token("text-leading")).toBe("1.75");
  expect(token("letter-spacing")).toBe("0.02em");
  expect(token("word-spacing")).toBe("0.1em");
  expect(token("mono")).toContain("JetBrains Mono");
  await change('[aria-label="Text size"]', "21");
  expect(token("text-size")).toBe("21px");
  button("Discard").click();
  await tick();
  expect(token("text-size")).toBe("16px");
  expect(write).not.toHaveBeenCalled();
});

it("keeps drafts through immediate theme saves and retries a failed typography save", async () => {
  await change('[aria-label="Weight"]', "600");
  button("Driftwood").click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Colors saved"));
  expect(resolvePreferences(await api.settingsGet()).typography.weight).toBe(550);
  expect(token("text-weight")).toBe("600");
  write.mockRejectedValueOnce(new Error("Offline"));
  button("Save changes").click();
  await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent).toContain("Offline"));
  button("Save changes").click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Changes saved"));
  const settings = await api.settingsGet();
  expect(settings.theme).toBe("driftwood");
  expect(resolvePreferences(settings).typography.weight).toBe(600);
  expect(settings.auto_approve).toBe(saved.auto_approve);
});

it("applies project overrides in chat and worker threads and returns to the global look", async () => {
  await change(".heading select", "p1");
  button("Pine").click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Colors saved"));
  await change('[aria-label="Letter spacing"]', "40");
  button("Save changes").click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Changes saved"));
  app.settings = await api.settingsGet();
  app.view = { kind: "project", id: "p1", section: "chat" };
  applyCurrentAppearance();
  expect(token("accent")).toBe("#276451");
  app.view = { kind: "thread", id: "worker", projectId: "p1" };
  applyCurrentAppearance();
  expect(token("letter-spacing")).toBe("0.04em");
  app.view = { kind: "ask" };
  applyCurrentAppearance();
  expect(token("accent")).toBe("#64355d");
  expect(token("letter-spacing")).toBe("0.02em");
});
