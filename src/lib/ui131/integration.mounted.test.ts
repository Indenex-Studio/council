// @vitest-environment jsdom
// The redesign's sections in one app: where one section's keys, links or data cross into another's.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../../App.svelte";
import { api, type Decision, type Item } from "../api.svelte";
import { chat } from "../chat.svelte";
import { projects } from "../projects.svelte";
import { layout } from "../remote.svelte";
import { app } from "../state.svelte";
import { annotations } from "./studio/annotations";
import * as store from "./annotations";
import { dictation } from "../voice.svelte";

let shell: ReturnType<typeof mount>;
const $ = <T extends HTMLElement = HTMLElement>(css: string) => document.querySelector<T>(css);
const focused = () => !!$(".shell.focused");
const named = (label: string, within = "main") => $<HTMLButtonElement>(`${within} [aria-label="${label}"]`)!;
/** A tab under the header. One inside a category is found by opening its menu. */
const tab = (name: string) => {
  const all = () => [...document.querySelectorAll<HTMLButtonElement>('nav[aria-label="Workspace"] button')];
  const find = () => all().find(b => b.firstChild!.textContent!.trim() === name);
  for (const c of all().filter(b => b.hasAttribute("aria-expanded"))) {
    if (find()) break;
    flushSync(() => c.click());
  }
  return find()!;
};

async function settle() {
  flushSync();
  await tick();
  await tick();
}
async function press(key: string, init: KeyboardEventInit = {}) {
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
  await settle();
}
async function click(b: HTMLElement) {
  b.focus();
  b.click();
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
  app.view = { kind: "project", id: "p1", section: "chat" };
  app.rightOpen = false;
  shell = mount(App, { target: document.body });
  await settle();
  await vi.waitFor(() => expect($("main .composer textarea")).toBeTruthy());
});

afterEach(async () => {
  await unmount(shell);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  projects.openDecisions = [];
  projects.decisionsStale = false;
  projects.decisionsClosed = new Set();
  app.switcherOpen = layout.narrow = layout.navOpen = false;
});

async function chatWithNotice() {
  const before = await api.projectChat("p1");
  const notice: Item = {
    id: "push", thread_id: before.coordinator!.id, kind: "note", label: "Council", data: null, ref: null, status: null, created_at: 5,
    text: `[Council] Claude web thread 7 pushed claude/tidy-harbour at ${"a".repeat(40)}. Council starts an independent review once the session marks its last commit finished, or when the branch stays unchanged for a while.`,
  };
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...before, items: [...before.items, notice], unchanged: false, revision: "notice" });
  app.view = { kind: "ask" };
  await settle();
  app.view = { kind: "project", id: "p1", section: "chat" };
  await settle();
  await vi.waitFor(() => expect($(".worker-updates")).toBeTruthy());
}

it.each(["Seats", "More"])("closes the chat's %s panel before Escape leaves Focus", async name => {
  await click(tab("Focus"));
  if (named(name).getAttribute("aria-expanded") === "false") await click(named(name));
  expect(named(name).getAttribute("aria-expanded")).toBe("true");
  $("main .composer textarea")!.focus();
  await press("Escape");
  expect(named(name).getAttribute("aria-expanded")).toBe("false");
  expect(document.activeElement).toBe(named(name));
  expect(focused()).toBe(true);
  await press("Escape");
  expect(focused()).toBe(false);
});

it("leaves Escape to a seat's account list and to text being composed", async () => {
  await click(tab("Focus"));
  if (named("Seats").getAttribute("aria-expanded") === "false") await click(named("Seats"));
  await vi.waitFor(() => expect(named("Coordinator account").disabled).toBe(false));
  named("Coordinator account").focus();
  await press("Escape");
  expect(named("Seats").getAttribute("aria-expanded")).toBe("true");
  expect(focused()).toBe(true);
  $("main .composer textarea")!.focus();
  await press("Escape", { isComposing: true });
  expect(named("Seats").getAttribute("aria-expanded")).toBe("true");
  expect(focused()).toBe(true);
});

it.each(["worker notices", "a seat's account list"])("gives Escape to the right one of dictation and %s", async inner => {
  vi.spyOn(api, "voiceArm").mockResolvedValue(undefined);
  vi.stubGlobal("AudioContext", class {
    sampleRate = 16000;
    createMediaStreamSource() { return { connect() {} }; }
    createScriptProcessor() { return { connect() {} }; }
    close() {}
  });
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true, value: { getUserMedia: async () => ({ getTracks: () => [] }) },
  });
  const before = await api.projectChat("p1");
  const notice: Item = {
    id: "push", thread_id: before.coordinator!.id, kind: "note", label: "Council", data: null, ref: null, status: null, created_at: 5,
    text: `[Council] Claude web thread 7 pushed claude/tidy-harbour at ${"a".repeat(40)}. Council starts an independent review once the session marks its last commit finished, or when the branch stays unchanged for a while.`,
  };
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...before, items: [...before.items, notice], unchanged: false, revision: "notice" });
  app.view = { kind: "ask" };
  await settle();
  app.view = { kind: "project", id: "p1", section: "chat" };
  await vi.waitFor(() => expect($(".worker-updates")).toBeTruthy());
  await click(tab("Focus"));
  const seats = inner !== "worker notices";
  if (seats) {
    if (named("Seats").getAttribute("aria-expanded") === "false") await click(named("Seats"));
    await vi.waitFor(() => expect(named("Coordinator account").disabled).toBe(false));
  }
  await click($("main .composer .mic")!);
  try {
    await vi.waitFor(() => expect(dictation.state).toBe("recording"));
    if (seats) named("Coordinator account").focus();
    else {
      await click($(".worker-updates summary")!);
      $<HTMLDetailsElement>(".worker-updates")!.open = true;
      $(".worker-updates")!.dispatchEvent(new Event("toggle"));
      await settle();
    }
    await press("Escape");
    // The notices handle Escape themselves. Seats is a layer, and dictation is the newer one.
    if (seats) expect(named("Seats").getAttribute("aria-expanded")).toBe("true");
    else expect($(".worker-updates[open]")).toBeNull();
    expect(dictation.state).toBe(seats ? "idle" : "recording");
    expect(focused()).toBe(true);
  } finally {
    dictation.cancel();
    Reflect.deleteProperty(navigator, "mediaDevices");
  }
});

it("finds a worker notice in the chat index, then Escape closes only the index", async () => {
  await chatWithNotice();
  await click(tab("Focus"));
  await click(named("Index"));
  const search = named("Search this chat") as unknown as HTMLInputElement;
  search.value = "tidy-harbour";
  search.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  expect([...document.querySelectorAll(".cindex .msg")].map(b => b.textContent)).toEqual([expect.stringContaining("claude/tidy-harbour")]);
  await press("Escape");
  expect($(".cindex")).toBeNull();
  expect(focused()).toBe(true);
  expect(document.activeElement).toBe(named("Index"));
});

it("opens the review dashboard, Studio's real notes and the appearance editor from the shell", async () => {
  await click(tab("Review"));
  expect($('main [aria-label="Review dashboard"]')).toBeTruthy();
  expect($("main .entry")).toBeNull();
  expect(annotations?.openDraft).toBe(store.openDraft);
  await click(tab("Studio"));
  await vi.waitFor(() => expect($("main h1")?.textContent).toBe("Visual Studio"));
  await click(tab("Operations"));
  await vi.waitFor(() => expect($("main h1")?.textContent).toBe("Workers"));
  await click(named("Typography", "header"));
  await vi.waitFor(() => expect(document.activeElement?.getAttribute("aria-label")).toBe("Reading font"));
  await click(named("Theme", "header"));
  await vi.waitFor(() => expect(document.activeElement?.getAttribute("aria-label")).toBe("Theme mode"));
  expect(named("Settings", "header").getAttribute("aria-current")).toBe("page");
});

it("closes focused worker updates before the Seats panel, then Seats, then Focus", async () => {
  await chatWithNotice();
  await click(tab("Focus"));
  if (named("Seats").getAttribute("aria-expanded") === "false") await click(named("Seats"));
  const updates = $<HTMLDetailsElement>(".worker-updates")!;
  updates.open = true;
  updates.dispatchEvent(new Event("toggle"));
  await settle();
  updates.querySelector("ol")!.focus();
  const state = () => [updates.open, named("Seats").getAttribute("aria-expanded") === "true", focused()];
  expect(state()).toEqual([true, true, true]);
  await press("Escape");
  expect(state()).toEqual([false, true, true]);
  expect(document.activeElement).toBe(updates.querySelector("summary"));
  await press("Escape");
  expect(state()).toEqual([false, false, true]);
  await press("Escape");
  expect(state()).toEqual([false, false, false]);
});

it("closes focused worker updates before the chat index, then the index, then Focus", async () => {
  await chatWithNotice();
  await click(tab("Focus"));
  await click(named("Index"));
  const updates = $<HTMLDetailsElement>(".worker-updates")!;
  updates.open = true;
  updates.dispatchEvent(new Event("toggle"));
  await settle();
  updates.querySelector("ol")!.focus();
  const state = () => [updates.open, !!$(".cindex"), focused()];
  expect(state()).toEqual([true, true, true]);
  await press("Escape");
  expect(state()).toEqual([false, true, true]);
  await press("Escape");
  expect(state()).toEqual([false, false, true]);
  await press("Escape");
  expect(state()).toEqual([false, false, false]);
});

const pickInSwitcher = async (name: string) => {
  await press("k", { ctrlKey: true });
  expect(app.switcherOpen).toBe(true);
  await click([...document.querySelectorAll<HTMLButtonElement>('[role="listbox"] button')].find(b => b.textContent!.includes(name))!);
};
async function openStudio() {
  await click(tab("Studio"));
  await vi.waitFor(() => expect($("main .tile .thumb")).toBeTruthy());
  await click($("main .tile .thumb")!);
  await loadPicture();
}
async function loadPicture() {
  await vi.waitFor(() => expect($("dialog .stage img")).toBeTruthy());
  const img = $("dialog .stage img")!;
  Object.defineProperties(img, { naturalWidth: { value: 800, configurable: true }, naturalHeight: { value: 450, configurable: true } });
  img.dispatchEvent(new Event("load"));
  await settle();
}
const note = () => $<HTMLTextAreaElement>('dialog [aria-label="Private note"]');
async function writeNote(text: string) {
  await click($("dialog .addNote")!);
  note()!.focus();
  note()!.value = text;
  note()!.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
}

it("asks before the quick switcher leaves an unfinished Studio note", async () => {
  const question = () => $<HTMLDialogElement>("dialog.ask");
  const answer = (name: string) => click([...question()!.querySelectorAll("button")].find(b => b.textContent === name)!);
  const chatOpen = vi.spyOn(chat, "open");
  await openStudio();
  await writeNote("The railing is too low");
  const studio = app.view;
  for (const destination of ["Settings", "Ask"]) {
    await pickInSwitcher(destination);
    // Nothing happens until the question is answered.
    expect(question()!.textContent).toContain("Discard the unfinished note?");
    expect(app.view).toBe(studio);
    await answer("Keep writing");
    expect(question()).toBeNull();
    expect(app.view).toBe(studio);
    expect(app.switcherOpen).toBe(false);
    expect($<HTMLDialogElement>("dialog")!.open).toBe(true);
    expect(note()!.value).toBe("The railing is too low");
  }
  expect(chatOpen).not.toHaveBeenCalled();
  await pickInSwitcher("Settings");
  await answer("Discard");
  expect(app.view.kind).toBe("settings");
  expect(app.mayLeave).toBeNull();
  // Without an unfinished note there is nothing to ask.
  await openStudio();
  await pickInSwitcher("Settings");
  expect(app.view.kind).toBe("settings");
  expect(question()).toBeNull();
});

it("holds decision cards in the chat after a lost connection, and drops the ones it closed", async () => {
  const before = await api.projectChat("p1");
  const decision = (id: string, more = {}) => ({ id, project_id: "p1", thread_id: null, asked_by: "Reviewer", question: id + "?",
    options: [], recommended: null, answer: null, images: [], concept_only: false, signoff_for: null, signoff_sha: null, ...more }) as unknown as Decision;
  const both = [decision("d1", { signoff_for: "t2", signoff_sha: "c".repeat(40) }), decision("d2", { options: ["Yes"] })];
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...before, decisions: both });
  app.view = { kind: "ask" };
  await settle();
  app.view = { kind: "project", id: "p1", section: "chat" };
  const cards = () => [...document.querySelectorAll(".decision")];
  await vi.waitFor(() => expect(cards()).toHaveLength(2));
  const answers = () => cards().flatMap(c => [...c.querySelectorAll<HTMLButtonElement>(".opts button")]).map(b => b.disabled);
  expect(answers()).toEqual([false, false]);
  const answered = vi.spyOn(api, "decisionAnswer").mockResolvedValue(undefined as never);
  const changes = cards()[0].querySelector<HTMLInputElement>("input")!;
  changes.value = "Lower the arch";
  changes.dispatchEvent(new Event("input", { bubbles: true }));
  projects.decisionsStale = true;
  await settle();
  expect(answers()).toEqual([true, true]);
  changes.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await settle();
  expect(answered).not.toHaveBeenCalled();
  // The correction being written survives the check.
  expect(changes.value).toBe("Lower the arch");
  projects.decisionsStale = false;
  projects.decisionsClosed = new Set(["d2"]);
  await settle();
  expect(cards()).toHaveLength(1);
  expect(cards()[0].querySelector("input")).toBe(changes);
  expect(answers()).toEqual([false]);
});

it("holds notes on a sign-off after a lost connection until it is confirmed", async () => {
  const [visual] = await api.visualsList("p1");
  const signoff = { id: "d1", project_id: "p1", answer: null, concept_only: false, signoff_for: "t2", images: [visual.id],
    signoff_sha: "c".repeat(40), question: "Final?" } as unknown as Decision;
  projects.openDecisions = [signoff];
  await openStudio();
  const revision = [...document.querySelectorAll<HTMLSelectElement>("dialog .notes select")].at(-1)!;
  revision.value = signoff.signoff_sha!;
  revision.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  await loadPicture();
  await writeNote("Check the arch");
  const keep = () => [...document.querySelectorAll<HTMLButtonElement>("dialog .notes button")].find(b => b.textContent === "Keep draft")!;
  expect(keep().disabled).toBe(false);
  projects.decisionsStale = true;
  await settle();
  expect(keep().disabled).toBe(true);
  expect($("dialog .notes")!.textContent).toContain("Waiting to confirm");
  projects.decisionsStale = false;
  await settle();
  expect(keep().disabled).toBe(false);
  expect(note()!.value).toBe("Check the arch");
  projects.openDecisions = [];
  await settle();
  expect($("dialog")!.textContent).toContain("Stale revision");
  expect(keep()?.disabled ?? true).toBe(true);
});
