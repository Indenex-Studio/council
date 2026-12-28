// @vitest-environment jsdom
// Mounts the real App: its root appearance effect runs after the Appearance editor's own effect, so only
// the whole tree shows which of the two has the last word.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import App from "./App.svelte";
import { api, type Settings } from "./lib/api.svelte";
import { app } from "./lib/state.svelte";
import { startWith, watchPatch } from "./lib/ui131/preferences/testPatch";
import { resolvePreferences } from "./lib/ui131/preferences";

const PROJECT = "p1";
const LINEN = { theme: "linen-cream", bg: "#fffcf5", accent: "#64355d", size: "22px" };
const DRIFTWOOD = { theme: "driftwood", bg: "#241f20", accent: "#ffc29d", size: "17px" };
const PINE = { ...DRIFTWOOD, accent: "#9ddccb" };

let view: ReturnType<typeof mount>;
let patch: ReturnType<typeof watchPatch>;
const root = document.documentElement;
const token = (key: string) => root.style.getPropertyValue("--" + key);
const look = () => ({ theme: root.dataset.themeId, bg: token("bg"), accent: token("accent"), size: token("text-size") });
const text = () => document.querySelector(".appearance")!.textContent;
const scope = () => document.querySelector<HTMLSelectElement>(".appearance .heading select")!;

function button(name: string, within = ".appearance") {
  return [...document.querySelectorAll<HTMLButtonElement>(within + " button")]
    .find(b => (b.getAttribute("aria-label") || b.textContent).includes(name))!;
}
async function settle() {
  await tick();
  await new Promise(done => setTimeout(done));
  await tick();
}
async function change(input: HTMLInputElement | HTMLSelectElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event(input.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  await settle();
}
const slide = (label: string, value: string) =>
  change(document.querySelector<HTMLInputElement>(`.appearance input[aria-label="${label}"]`)!, value);
async function click(name: string, done?: string) {
  button(name).click();
  if (done) await vi.waitFor(() => expect(text()).toContain(done));
  await settle();
}
async function saveWorkers(max_workers: number) {
  const now = await api.settingsGet();
  await app.saveSettings({ ...now, max_workers }, now);
}
async function go(next: typeof app.view) {
  app.view = next;
  await settle();
}

beforeEach(async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  HTMLElement.prototype.scrollTo = vi.fn();
  localStorage.clear();
  localStorage.setItem("council.settingsTab", "appearance");
  root.removeAttribute("style");
  await startWith({
    ...await api.settingsGet(), theme: "linen-cream", font: "lexend", text_size: 22, ui_zoom: 100, max_workers: 3,
    ui_preferences: { version: 1, preset: "open", projects: { [PROJECT]: { theme: "driftwood", text_size: 17 } } },
  } as Settings);
  patch = watchPatch();
  app.settings = null;
  app.view = { kind: "settings" };
  view = mount(App, { target: document.body });
  // App loads settings and projects itself, so both effects run in their real order.
  await vi.waitFor(() => expect(scope()?.querySelector(`option[value="${PROJECT}"]`)).toBeTruthy());
  await settle();
  expect(look()).toEqual(LINEN);
});

afterEach(async () => {
  await unmount(view);
  patch.mockRestore();
  vi.unstubAllGlobals();
});

it("keeps the selected project's look when its accent is saved, and restores each view on leaving", async () => {
  await change(scope(), PROJECT);
  expect(look()).toEqual(DRIFTWOOD);
  await click("Pine", "Colors saved");
  expect(scope().value).toBe(PROJECT);
  expect(look()).toEqual(PINE);

  const saved = await api.settingsGet();
  expect(resolvePreferences(saved, PROJECT)).toMatchObject({ accent: "pine", theme: { theme: "driftwood" }, typography: { text_size: 17 } });
  expect(resolvePreferences(saved)).toMatchObject({ accent: "default", theme: { theme: "linen-cream" }, typography: { text_size: 22 } });

  await go({ kind: "ask" });
  expect(look()).toEqual(LINEN);
  await go({ kind: "project", id: PROJECT, section: "files" });
  expect(look()).toEqual(PINE);
  await go({ kind: "settings" });
  expect(look()).toEqual(LINEN);
});

it("keeps the project's look when its typography is saved", async () => {
  await change(scope(), PROJECT);
  await slide("Text size", "19");
  await slide("Letter spacing", "40");
  await click("Save changes", "Changes saved");
  expect(look()).toEqual({ ...DRIFTWOOD, size: "19px" });
  expect(token("letter-spacing")).toBe("0.04em");
  expect((await api.settingsGet()).text_size).toBe(22);
});

it("keeps an unsaved type draft through a color save, then discards or saves it", async () => {
  await change(scope(), PROJECT);
  await slide("Text size", "20");
  await slide("Weight", "650");
  await click("Pine", "Colors saved");
  expect(look()).toEqual({ ...PINE, size: "20px" });
  expect(token("text-weight")).toBe("650");
  expect(resolvePreferences(await api.settingsGet(), PROJECT).typography).toMatchObject({ text_size: 17, weight: 550 });

  await click("Discard");
  expect(look()).toEqual(PINE);
  expect(token("text-weight")).toBe("550");

  await slide("Text size", "20");
  await click("Save changes", "Changes saved");
  expect(look()).toEqual({ ...PINE, size: "20px" });
});

it("keeps a global type and zoom draft through a color save", async () => {
  await slide("Text size", "14");
  await slide("Interface zoom", "120");
  await click("Driftwood", "Colors saved");
  expect(look()).toEqual({ ...DRIFTWOOD, size: "14px" });
  expect(document.querySelector<HTMLInputElement>('[aria-label="Interface zoom"]')!.value).toBe("120");
  expect(await api.settingsGet()).toMatchObject({ theme: "driftwood", text_size: 22, ui_zoom: 100 });
});

it("keeps the preview when an unrelated setting is saved or settings are loaded again", async () => {
  await change(scope(), PROJECT);
  await saveWorkers(7);
  await settle();
  expect(look()).toEqual(DRIFTWOOD);

  await slide("Text size", "21");
  await saveWorkers(8);
  await settle();
  expect(look()).toEqual({ ...DRIFTWOOD, size: "21px" });
  await app.load();
  await settle();
  expect(look()).toEqual({ ...DRIFTWOOD, size: "21px" });
  // Choosing Settings again while it is open keeps the editor, and so its preview.
  await go({ kind: "settings" });
  expect(look()).toEqual({ ...DRIFTWOOD, size: "21px" });
  expect(await api.settingsGet()).toMatchObject({ max_workers: 8, text_size: 22 });
});

it("keeps the draft when a color save fails", async () => {
  await change(scope(), PROJECT);
  await slide("Text size", "20");
  patch.mockRejectedValueOnce(new Error("Offline"));
  await click("Pine", "Offline");
  expect(look()).toEqual({ ...DRIFTWOOD, size: "20px" });
});

it("keeps an unsaved draft across Settings sections without showing or saving it there", async () => {
  await change(scope(), PROJECT);
  await slide("Text size", "20");
  button("General", ".settings").click();
  await settle();
  expect(document.querySelector(".appearance")).toBeNull();
  expect(look()).toEqual(LINEN);
  // A save made in another section doesn't bring the preview back or store it.
  await saveWorkers(5);
  await settle();
  expect(look()).toEqual(LINEN);
  expect(resolvePreferences(await api.settingsGet(), PROJECT).typography.text_size).toBe(17);

  button("Appearance", ".settings").click();
  await settle();
  expect(scope().value).toBe(PROJECT);
  expect(text()).toContain("Unsaved changes");
  expect(look()).toEqual({ ...DRIFTWOOD, size: "20px" });
  await click("Save changes", "Changes saved");
  expect(resolvePreferences(await api.settingsGet(), PROJECT).typography.text_size).toBe(20);
});

it("drops an unsaved draft and the project's look when leaving Settings", async () => {
  await change(scope(), PROJECT);
  await slide("Text size", "20");
  await go({ kind: "ask" });
  expect(look()).toEqual(LINEN);
  await go({ kind: "settings" });
  expect(scope().value).toBe("");
  expect(look()).toEqual(LINEN);
  await slide("Text size", "14");
  expect(look()).toEqual({ ...LINEN, size: "14px" });
  await go({ kind: "project", id: PROJECT, section: "files" });
  expect(look()).toEqual(DRIFTWOOD);
  expect((await api.settingsGet()).text_size).toBe(22);
});

it("remembers the saved global theme for the next start, never a project's", async () => {
  const remembered = () => localStorage.getItem("council.themeTokens");
  await change(scope(), PROJECT);
  await click("Pine", "Colors saved");
  expect(remembered()).toBe("linen-cream");
  await change(scope(), "");
  await click("Driftwood", "Colors saved");
  expect(remembered()).toBe("driftwood");
});

it("keeps what is changed in a reopened editor while an earlier save finishes", async () => {
  await slide("Weight", "600");
  let finish!: () => void;
  const wait = new Promise<void>(done => (finish = done));
  patch.mockImplementationOnce(async sent => { await wait; return api.preferencesPatch(sent); });
  await click("Save changes");
  button("General", ".settings").click();
  await settle();
  button("Appearance", ".settings").click();
  await settle();
  await slide("Text size", "20");
  finish();
  await vi.waitFor(async () => expect(resolvePreferences(await api.settingsGet()).typography.weight).toBe(600));
  await settle();
  expect(resolvePreferences(await api.settingsGet()).typography.text_size).toBe(22);
  expect(look().size).toBe("20px");
  await click("Save changes", "Changes saved");
  expect(resolvePreferences(await api.settingsGet()).typography).toMatchObject({ weight: 600, text_size: 20 });
});
