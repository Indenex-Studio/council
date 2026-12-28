// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import Settings from "./Settings.svelte";
import { app } from "../lib/state.svelte";
import { api, type Settings as Saved } from "../lib/api.svelte";
import { mockInvoke } from "../lib/devmock";

let view: ReturnType<typeof mount>;
let opened: Saved;
const $ = <T extends HTMLElement>(css: string) => document.querySelector<T>(css)!;
const button = (name: string) => [...document.querySelectorAll("button")].find(b => b.textContent.trim() === name);
const text = () => document.body.textContent;
async function type(css: string, value: string) {
  const input = $<HTMLInputElement>(css);
  input.value = value;
  input.dispatchEvent(new Event(input.tagName === "SELECT" ? "change" : "input", { bubbles: true }));
  await tick();
}
async function tab(label: string) {
  [...document.querySelectorAll("button")].find(b => b.textContent.includes(label))!.click();
  await tick();
}
async function elsewhere(changes: Partial<Saved>) {
  await mockInvoke("test_settings_file", { changes });
  steps.push({ elsewhere: changes });
}

// What the form really sends is kept in a file that settings_patch_tests.rs replays on the real backend.
// Write it again with VITE_UPDATE_PAYLOADS=1.
const PAYLOADS = "src-tauri/src/settings_form_payloads.json";
type Step = { elsewhere: Partial<Saved> } | { settings: Saved; base: Saved; saved: boolean; then: Partial<Saved> };
let steps: Step[] = [];
const copy = <T,>(v: T): T => JSON.parse(JSON.stringify(v));
function record() {
  steps = [];
  const save = app.saveSettings.bind(app);
  vi.spyOn(app, "saveSettings").mockImplementation(async (settings, base) => {
    const sent = copy({ settings, base });
    const error = await save(settings, base).then(() => null, (e) => e);
    const { auto_approve, max_workers, user_name, allowed_sites, command_allowlist } = error ? await store() : copy(app.settings!);
    steps.push({ ...sent, saved: !error, then: { auto_approve, max_workers, user_name, allowed_sites, command_allowlist } });
    if (error) throw error;
  });
}
async function sameAsReplayed(name: string) {
  const fs = await vi.importActual<{ readFileSync(p: string, e: string): string; writeFileSync(p: string, s: string): void }>("node:fs");
  const all = JSON.parse(fs.readFileSync(PAYLOADS, "utf8"));
  if (import.meta.env.VITE_UPDATE_PAYLOADS) {
    all[name] = steps;
    const text = Object.entries(all).map(([k, v]) => `${JSON.stringify(k)}: [\n${(v as Step[]).map(x => JSON.stringify(x)).join(",\n")}\n]`);
    fs.writeFileSync(PAYLOADS, `{\n${text.join(",\n")}\n}\n`);
  } else expect(steps).toEqual(all[name]);
}
/** Reads what is stored even while a test holds back the form's own reads. */
const store = () => mockInvoke<Saved>("settings_get");
/** Opens the form on other settings than beforeEach did. */
async function reopen(changes: Partial<Saved>) {
  await unmount(view);
  await elsewhere(changes);
  app.settings = opened = await store();
  record();
  view = mount(Settings, { target: document.body });
  await tick();
}
async function save(done = "Saved.") {
  button("Save")!.click();
  await tick();
  await vi.waitFor(() => expect(text()).toContain(done));
  await tick();
}
const value = (css: string) => $<HTMLInputElement>(css).value;

beforeEach(async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  localStorage.setItem("council.settingsTab", "general");
  await elsewhere({ auto_approve: "all", max_workers: 3, user_name: "You", allowed_sites: ["example.com"], command_allowlist: ["cargo test"] });
  opened = await api.settingsGet();
  app.settings = opened;
  app.view = { kind: "settings" };
  view = mount(Settings, { target: document.body });
  await tick();
});
afterEach(async () => {
  await unmount(view);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it("saves only what was edited, and then shows the current settings", async () => {
  await type("#un", "Ada");
  await elsewhere({ auto_approve: "off", max_workers: 1 });
  await api.preferencesPatch({ expected: { theme: opened.theme }, changes: { theme: "ink" } });
  button("Save")!.click();
  await vi.waitFor(() => expect(text()).toContain("Saved."));
  expect(await api.settingsGet()).toEqual({ ...opened, theme: "ink", user_name: "Ada", auto_approve: "off", max_workers: 1 });
  await tab("Workers");
  expect($<HTMLInputElement>("#mw").value).toBe("1");
  expect($<HTMLSelectElement>("#aa").value).toBe("off");
  // The next save is based on those.
  await type("#mw", "2");
  button("Save")!.click();
  await vi.waitFor(async () => expect(await api.settingsGet()).toMatchObject({ max_workers: 2, auto_approve: "off", user_name: "Ada" }));
});

it("saves nothing when an edited setting was changed elsewhere, and Discard shows the current one", async () => {
  await type("#un", "Ada");
  await tab("Workers");
  await type("#mw", "8");
  await elsewhere({ max_workers: 1 });
  button("Save")!.click();
  await vi.waitFor(() => expect(text()).toContain("changed elsewhere meanwhile: max workers"));
  expect(await api.settingsGet()).toEqual({ ...opened, max_workers: 1 });
  expect($<HTMLInputElement>("#mw").value).toBe("8");
  await vi.waitFor(() => expect(app.settings!.max_workers).toBe(1));
  button("Discard")!.click();
  await tick();
  expect($<HTMLInputElement>("#mw").value).toBe("1");
});

it("keeps what is typed while a save is under way", async () => {
  await tab("Workers");
  await type("#mw", "4");
  button("Save")!.click();
  await type("#mw", "5");
  await type("#ws", "example.com\nexample.org");
  await vi.waitFor(async () => expect((await api.settingsGet()).max_workers).toBe(4));
  await vi.waitFor(() => expect(app.settings!.max_workers).toBe(4));
  await tick();
  expect($<HTMLInputElement>("#mw").value).toBe("5");
  button("Save")!.click();
  await vi.waitFor(async () => expect(await api.settingsGet()).toMatchObject({ max_workers: 5, allowed_sites: ["example.com", "example.org"] }));
});

it("A: Discard during a save shows its result, and an unrelated save later keeps approvals off", async () => {
  await reopen({ auto_approve: "all" });
  await tab("Workers");
  await type("#aa", "off");
  button("Save")!.click();
  await tick();
  button("Discard")!.click();
  await tick();
  expect(value("#aa")).toBe("all");
  await vi.waitFor(() => expect(text()).toContain("Saved."));
  expect(value("#aa")).toBe("off");
  expect(button("Save")).toBeUndefined();
  await tab("General");
  await type("#un", "Ada");
  await save();
  await tab("Workers");
  expect(value("#aa")).toBe("off");
  expect(await store()).toEqual({ ...opened, auto_approve: "off", user_name: "Ada" });
  await sameAsReplayed("A");
});

it("B: Discard while the settings are read again after a conflict shows the current ones", async () => {
  await reopen({ auto_approve: "all", max_workers: 3 });
  await tab("Workers");
  await type("#mw", "8");
  await elsewhere({ auto_approve: "off", max_workers: 1 });
  let answer = () => {};
  const read = vi.spyOn(api, "settingsGet").mockImplementation(async () => {
    const now = await store();
    await new Promise<void>(done => { answer = done; });
    return now;
  });
  await save("changed elsewhere meanwhile: max workers");
  await vi.waitFor(() => expect(read).toHaveBeenCalled());
  await new Promise(done => setTimeout(done, 200));
  button("Discard")!.click();
  await tick();
  expect(value("#mw")).toBe("3");
  // Typed after Discard, so it stays.
  await type("#hb", "7");
  answer();
  await vi.waitFor(() => expect(value("#mw")).toBe("1"));
  expect([value("#aa"), value("#hb")]).toEqual(["off", "7"]);
  read.mockRestore();
  await save();
  expect(await store()).toEqual({ ...opened, auto_approve: "off", max_workers: 1, heartbeat_minutes: 7 });
  await sameAsReplayed("B");
});

const ODD = { allowed_sites: ["www.example.com"], command_allowlist: [" make test ", "cargo  test"] };
it("C: lists that weren't edited stay exactly as they are", async () => {
  await reopen(ODD);
  await type("#un", "Ada");
  await save();
  expect(await store()).toEqual({ ...opened, ...ODD, user_name: "Ada" });
  await sameAsReplayed("C");
});

it("D: a name save succeeds and keeps list entries that another window added", async () => {
  await reopen(ODD);
  await type("#un", "Ada");
  const added = { allowed_sites: [...ODD.allowed_sites, "docs.example.org"], command_allowlist: [...ODD.command_allowlist, " npm test "] };
  await elsewhere(added);
  await save();
  expect(await store()).toEqual({ ...opened, ...added, user_name: "Ada" });
  await tab("Workers");
  expect(value("#ws")).toBe("www.example.com\ndocs.example.org");
  await sameAsReplayed("D");
});

it("normalizes only the list that was edited", async () => {
  await reopen(ODD);
  await tab("Workers");
  await type("#ws", "https://www.Example.com/docs\nexample.com");
  await save();
  expect(await store()).toMatchObject({ allowed_sites: ["example.com"], command_allowlist: ODD.command_allowlist });
  await type("#al", " make test \n\nnpm test ");
  await save();
  expect(await store()).toMatchObject({ allowed_sites: ["example.com"], command_allowlist: ["make test", "npm test"] });
  await sameAsReplayed("edited lists");
});

it("sends a second Save after the first, with what was typed in between", async () => {
  await reopen({});
  await type("#un", "Ada");
  button("Save")!.click();
  await type("#un", "Eve");
  button("Save")!.click();
  await vi.waitFor(async () => expect((await store()).user_name).toBe("Eve"));
  await vi.waitFor(() => expect(text()).toContain("Saved."));
  expect(value("#un")).toBe("Eve");
  expect(steps.map(s => "settings" in s && s.settings.user_name)).toEqual(["Ada", "Eve"]);
});

it("keeps what is typed after a Discard during a save", async () => {
  await reopen({ auto_approve: "all" });
  await tab("Workers");
  await type("#aa", "off");
  button("Save")!.click();
  await tick();
  button("Discard")!.click();
  await type("#mw", "5");
  await type("#ws", "example.com\nexample.org");
  await vi.waitFor(() => expect(value("#aa")).toBe("off"));
  expect([value("#mw"), value("#ws")]).toEqual(["5", "example.com\nexample.org"]);
  await save();
  expect(await store()).toMatchObject({ auto_approve: "off", max_workers: 5, allowed_sites: ["example.com", "example.org"] });
});
