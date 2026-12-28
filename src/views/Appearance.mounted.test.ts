// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import Appearance from "./Appearance.svelte";
import { app, appearancePort, applyCurrentAppearance } from "../lib/state.svelte";
import { api, type Settings } from "../lib/api.svelte";
import { projects } from "../lib/projects.svelte";
import { resolvePreferences } from "../lib/ui131/preferences";
import { startWith, watchPatch } from "../lib/ui131/preferences/testPatch";

let view: ReturnType<typeof mount>;
let saved: Settings;
let patch: ReturnType<typeof watchPatch>;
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
  await startWith(saved);
  patch = watchPatch();
  view = mount(Appearance, { target: document.body });
  await tick();
});

afterEach(async () => {
  await unmount(view);
  patch.mockRestore();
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
  expect(patch).not.toHaveBeenCalled();
});

it("keeps the footer out of the way while there is nothing to save", async () => {
  const footer = document.querySelector("footer")!;
  expect(footer.classList.contains("shown")).toBe(false);
  await change('[aria-label="Text size"]', "21");
  expect(footer.classList.contains("shown")).toBe(true);
  button("Discard").click();
  await tick();
  expect(footer.classList.contains("shown")).toBe(false);
});

it("keeps drafts through immediate theme saves and retries a failed typography save", async () => {
  await change('[aria-label="Weight"]', "600");
  button("Driftwood").click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Colors saved"));
  expect(resolvePreferences(await api.settingsGet()).typography.weight).toBe(550);
  expect(token("text-weight")).toBe("600");
  patch.mockRejectedValueOnce(new Error("Offline"));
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

it("previews but saves nothing when a backend can't change preferences alone", async () => {
  await unmount(view);
  delete appearancePort.patch;
  const write = vi.spyOn(api, "settingsSet");
  view = mount(Appearance, { target: document.body });
  await tick();
  expect(document.body.textContent).toContain("can't save appearance changes safely yet");
  expect(document.body.textContent).not.toContain("save immediately");
  await change('[aria-label="Text size"]', "21");
  for (const name of ["Driftwood", "Pine", "Save changes"]) {
    button(name).click();
    await vi.waitFor(() => expect(document.querySelector('[role="alert"]')?.textContent).toContain("safely yet"));
  }
  // The draft stays on screen, and nothing went to the backend by any route.
  expect(token("text-size")).toBe("21px");
  expect(token("accent")).toBe("#64355d");
  expect(write).not.toHaveBeenCalled();
  expect(await api.settingsGet()).toEqual(saved);
  write.mockRestore();
  appearancePort.patch = patch;
});

it("saves on newer settings without touching approvals or limits, and never through settings_set", async () => {
  const write = vi.spyOn(api, "settingsSet");
  const opened = await api.settingsGet();
  // Another window turns approvals off, lowers the limit and picks a font while this editor is open.
  await api.settingsSet({ ...opened, auto_approve: "off", max_workers: 1 }, opened);
  await api.preferencesPatch({ expected: { font: "lexend" }, changes: { font: "plex" } });
  write.mockClear();
  button("Driftwood").click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Colors saved"));
  expect(await api.settingsGet()).toEqual({ ...opened, auto_approve: "off", max_workers: 1, font: "plex", theme: "driftwood" });
  expect(app.settings).toEqual(await api.settingsGet());
  expect(patch).toHaveBeenCalledExactlyOnceWith({ expected: { theme: "linen-cream" }, changes: { theme: "driftwood" } });
  expect(write).not.toHaveBeenCalled();
  write.mockRestore();
  const now = await api.settingsGet();
  await api.settingsSet({ ...now, auto_approve: opened.auto_approve, max_workers: opened.max_workers }, now);
});

it.each(["saved", "failed"])("keeps keyboard focus on a color control when its change is %s", async (outcome) => {
  // Browsers move focus to the page when the focused control is disabled. jsdom doesn't, so the test does it.
  patch.mockImplementation(async (...args) => {
    (document.activeElement as HTMLElement).blur();
    if (outcome === "failed") throw new Error("Offline");
    return api.preferencesPatch(...args);
  });
  for (const [i, name] of ["Driftwood", "Rose"].entries()) {
    const control = button(name);
    control.focus();
    control.click();
    await vi.waitFor(() => {
      expect(patch).toHaveBeenCalledTimes(i + 1);
      expect(document.querySelector("fieldset")!.disabled).toBe(false);
    });
    await vi.waitFor(() => expect(document.activeElement).toBe(control));
  }
});

it("leaves focus alone when it went elsewhere during a save", async () => {
  const other = document.body.appendChild(document.createElement("button"));
  patch.mockImplementation(async (...args) => { other.focus(); return api.preferencesPatch(...args); });
  const control = button("Driftwood");
  control.focus();
  control.click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Colors saved"));
  await tick();
  await tick();
  expect(document.activeElement).toBe(other);
  other.remove();
});
