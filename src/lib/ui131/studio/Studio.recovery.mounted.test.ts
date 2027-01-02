// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import Visuals from "../../../views/Visuals.svelte";
import { api, type Project, type Visual } from "../../api.svelte";
import { app } from "../../state.svelte";
import type { Draft, DraftView, Note, Target } from "./annotations";

const id = "paper";
const make = (key: string, mime = "image/png"): Visual => ({
  project_id: id, id: key, caption: key, mime, kind: "progress", file: key,
  by_label: "Worker", by_backend: "codex", created_at: 1, status: "new", feedback: null, thread_id: null,
});
const stage = { left: 0, top: 0, right: 800, bottom: 450, width: 800, height: 450, x: 0, y: 0 };
const nativeClose = HTMLDialogElement.prototype.close;
const nativeShow = HTMLDialogElement.prototype.showModal;
let list: Visual[];
let shown: HTMLDialogElement[] = [];
let target: HTMLElement;
let component: ReturnType<typeof mount> | undefined;
const question = () => document.querySelector<HTMLDialogElement>("dialog.ask");

vi.mock("../../api.svelte", async original => {
  const module = await original<typeof import("../../api.svelte")>();
  return { ...module, visualUrl: (id: string) => "/api/visual/" + id, onEvent: async () => () => {} };
});

// Uses the T625 store when it is in the build. Without it a store in memory stands in, so
// these tests never pass by skipping the notes.
vi.mock("./annotations", async original => {
  const module = await original<typeof import("./annotations")>();
  if (module.annotations) return module;
  const stores = new Map<string, Draft>();
  const openDraft = (target: Target): Draft => {
    const known = stores.get(target.visual_id);
    if (known) return known;
    const watchers = new Set<(view: DraftView) => void>();
    const draft = {
      view: { target, notes: [], canUndo: false, saved: true, stale: false, problem: null } as DraftView,
      subscribe(run: (view: DraftView) => void) { watchers.add(run); run(draft.view); return () => watchers.delete(run); },
      add(note: Omit<Note, "id">) {
        const id = "note-" + (draft.view.notes.length + 1);
        draft.view = { ...draft.view, notes: [...draft.view.notes, { ...note, id }] };
        for (const run of watchers) run(draft.view);
        return id;
      },
    };
    stores.set(target.visual_id, draft as unknown as Draft);
    return draft as unknown as Draft;
  };
  const annotations = {
    bindVisual: (project_id: string, v: Visual, size: { width: number; height: number }, commit: string | null) =>
      ({ project_id, visual_id: v.id, mime: v.mime, created_at: v.created_at, commit, ...size }),
    openDraft,
    mediaState: () => "current",
    listDrafts: () => ({
      drafts: [...stores.values()].map(d => ({ target: d.view.target, notes: d.view.notes.length, saved: true, canUndo: false })),
      unreadable: [], available: true,
    }),
    toView: () => ({ x: 1, y: 1, width: 0, height: 0 }),
    toMedia: () => ({ x: .5, y: .5 }),
  };
  return { ...module, annotations };
});

const find = <T extends HTMLElement = HTMLElement>(selector: string) => target.querySelector<T>(selector);
const dialog = () => find<HTMLDialogElement>("dialog")!;
const mode = (name: string) => [...target.querySelectorAll<HTMLButtonElement>(".mode button")].find(b => b.textContent === name)!;
function click(selector: string) {
  const button = find<HTMLButtonElement>(selector)!;
  expect(button, selector).toBeTruthy();
  button.click();
  flushSync();
}
const open = (nth = 1) => click(".tile:nth-child(" + nth + ") .thumb");
async function render() {
  component = mount(Visuals, { target, props: { project: { id, name: "Paper Garden" } as Project } });
  flushSync();
  await tick();
  await tick();
}
function loadedImage() {
  const img = find<HTMLImageElement>(".stage img")!;
  Object.defineProperties(img, { naturalWidth: { value: 800 }, naturalHeight: { value: 450 } });
  img.dispatchEvent(new Event("load"));
  flushSync();
}
async function write(text: string) {
  click(".addNote");
  await tick();
  const field = find<HTMLTextAreaElement>("textarea")!;
  field.focus();
  field.value = text;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
}
/** The browser reports a close a moment after hiding the dialog. */
async function settle() {
  await new Promise(done => setTimeout(done));
  flushSync();
}
/** Escape once the browser no longer lets the page refuse it: an uncancelable cancel, then a close. */
async function forcedEscape() {
  const event = new Event("cancel", { cancelable: false });
  dialog().dispatchEvent(event);
  await tick();
  flushSync();
  expect(event.defaultPrevented).toBe(false);
  target.querySelector("dialog")?.close();
  await settle();
}

beforeEach(() => {
  shown = [];
  list = [make("iris"), make("rose")];
  target = document.createElement("main");
  document.body.appendChild(target);
  vi.spyOn(api, "visualsList").mockImplementation(async () => list);
  HTMLDialogElement.prototype.showModal = function () {
    this.open = true;
    shown.push(this);
    this.querySelector<HTMLButtonElement>("button")?.focus();
  };
  HTMLDialogElement.prototype.close = function () {
    if (!this.open) return;
    this.open = false;
    (document.activeElement as HTMLElement | null)?.blur();
    setTimeout(() => this.dispatchEvent(new Event("close")));
  };
  Object.assign(URL, { createObjectURL: () => "blob:fixture", revokeObjectURL: vi.fn() });
  Object.assign(HTMLMediaElement.prototype, { play: vi.fn(async () => {}), pause: vi.fn(), load: vi.fn() });
  HTMLElement.prototype.scrollIntoView = vi.fn();
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ ...stage, toJSON: () => stage });
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    const v = list.find(v => url.endsWith("/" + v.id))!;
    return new Response("clip", { headers: { "Content-Type": v.mime } });
  }));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(async () => {
  app.switcherOpen = false;
  if (component) await unmount(component);
  component = undefined;
  await settle();
  target.remove();
  HTMLDialogElement.prototype.close = nativeClose;
  HTMLDialogElement.prototype.showModal = nativeShow;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it("brings back the unfinished note when the browser closes the studio despite a declined Escape", async () => {
  await render();
  open();
  loadedImage();
  await write("Move the flower");
  const field = find("textarea")!;
  for (let press = 1; press <= 2; press++) {
    await forcedEscape();
    // The question is shown again after the studio, so it is in front and can be answered.
    expect(question()!.textContent).toContain("Discard the unfinished note?");
    expect(shown.at(-1)).toBe(question());
    question()!.querySelector("button")!.click();
    await settle();
    expect(question()).toBeNull();
    expect(dialog().open).toBe(true);
    expect(find("textarea")).toBe(field);
    expect((field as HTMLTextAreaElement).value).toBe("Move the flower");
    expect(document.activeElement).toBe(field);
  }
  // The note can still be kept, and other media can still be opened.
  click("form.note [type=submit]");
  expect(find("article.note")!.textContent).toContain("Move the flower");
  click(".exit");
  expect(find("dialog")).toBeNull();
  open(2);
  expect(dialog().open).toBe(true);
  expect(find(".stage img")!.getAttribute("src")).toBe("/api/visual/rose");
});

it("restores the studio after a native close without a cancel event", async () => {
  await render();
  open();
  loadedImage();
  dialog().close();
  await settle();
  expect(dialog().open).toBe(true);
  click(".record:nth-child(2)");
  expect(find(".stage img")!.getAttribute("src")).toBe("/api/visual/rose");
});

it("leaves on an Escape the browser forces when nothing is unfinished, and opens another tile", async () => {
  await render();
  open();
  loadedImage();
  await forcedEscape();
  expect(find("dialog")).toBeNull();
  open(2);
  expect(dialog().open).toBe(true);
  expect(find(".stage img")!.getAttribute("src")).toBe("/api/visual/rose");
});

it("stays closed for the Ctrl+K switcher and returns with the unfinished note", async () => {
  await render();
  open();
  loadedImage();
  await write("Keep me");
  const show = vi.spyOn(HTMLDialogElement.prototype, "showModal");
  app.switcherOpen = true;
  flushSync();
  await settle();
  expect(dialog().open).toBe(false);
  expect(show).not.toHaveBeenCalled();
  app.switcherOpen = false;
  flushSync();
  await settle();
  expect(dialog().open).toBe(true);
  expect(show).toHaveBeenCalledTimes(1);
  expect(find<HTMLTextAreaElement>("textarea")!.value).toBe("Keep me");
  expect(question()).toBeNull();
});

async function video(selector: string, duration: number) {
  await vi.waitFor(() => expect(find(selector + " video")).toBeTruthy());
  const element = find<HTMLVideoElement>(selector + " video")!;
  const state = { duration, currentTime: 0, writes: 0 };
  Object.defineProperties(element, {
    duration: { get: () => state.duration },
    currentTime: { get: () => state.currentTime, set: (at: number) => { state.currentTime = at; state.writes++; } },
    videoWidth: { value: 640 }, videoHeight: { value: 360 },
  });
  element.dispatchEvent(new Event("loadeddata"));
  flushSync();
  return {
    element, state,
    /** Playback reached the end, which is when a streamed file gets its length. */
    finish(seconds: number) {
      Object.assign(state, { duration: seconds, currentTime: seconds });
      for (const type of ["durationchange", "timeupdate", "pause", "ended"]) element.dispatchEvent(new Event(type));
      flushSync();
    },
  };
}
const slider = () => find<HTMLInputElement>('input[aria-label="Video position"]');
const step = () => find<HTMLButtonElement>('[aria-label="Forward one second"]')!;

it("plays a video of unknown length and holds back seeking, comparing and notes until it is known", async () => {
  list = [make("stream", "video/webm"), make("clip", "video/webm")];
  await render();
  open();
  const { element, state, finish } = await video(".stage", Infinity);
  expect(find(".stage.failed")).toBeNull();
  expect(slider()).toBeNull();
  expect(step().disabled).toBe(true);
  expect(mode("Compare").disabled).toBe(true);
  expect(find(".addNote")).toBeNull();
  expect(find(".clock")!.textContent).not.toMatch(/Infinity|NaN/);

  const play = find<HTMLButtonElement>(".play[aria-label]")!;
  expect(play.disabled).toBe(false);
  play.click();
  await tick();
  expect(element.play).toHaveBeenCalledTimes(1);
  state.currentTime = 1.5;
  element.dispatchEvent(new Event("timeupdate"));
  flushSync();
  expect(find(".clock")!.textContent).toContain("00:01.500");
  expect(play.getAttribute("aria-label")).toBe("Pause");
  expect(state.writes).toBe(0);

  finish(2.96);
  expect(play.getAttribute("aria-label")).toBe("Play");
  expect(slider()!.max).toBe("2.96");
  expect(mode("Compare").disabled).toBe(false);
  slider()!.value = "1.25";
  slider()!.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
  expect(state.currentTime).toBe(1.25);
  await write("This frame");
  click("form.note [type=submit]");
  expect(find("article.note")!.textContent).toContain("00:01.250");

  mode("Compare").click();
  flushSync();
  const picker = find<HTMLSelectElement>(".pick select")!;
  picker.value = "clip";
  picker.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
  await video(".clip", 2);
  expect(find(".divider")).toBeTruthy();
  expect(slider()!.max).toBe("2");
});

it("returns to Preview if Compare was chosen before the length turned out to be unknown", async () => {
  list = [make("stream", "video/webm"), make("clip", "video/webm")];
  await render();
  open();
  mode("Compare").click();
  flushSync();
  expect(find(".pick")).toBeTruthy();
  await video(".stage", Infinity);
  expect(find(".pick")).toBeNull();
  expect(mode("Preview").getAttribute("aria-pressed")).toBe("true");
  expect(target.textContent).toContain("Its length is not known yet");
  expect(find<HTMLButtonElement>(".play[aria-label]")!.disabled).toBe(false);
});

it("refuses a reference of unknown length without losing the preview", async () => {
  list = [make("clip", "video/webm"), make("stream", "video/webm")];
  await render();
  open();
  await video(".stage", 12);
  mode("Compare").click();
  flushSync();
  const picker = find<HTMLSelectElement>(".pick select")!;
  picker.value = "stream";
  picker.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
  await video(".clip", Infinity);
  expect(find(".clip, .divider")).toBeNull();
  expect(target.textContent).toContain("can't be the reference");
  mode("Preview").click();
  flushSync();
  expect(slider()!.max).toBe("12");
  expect(slider()!.disabled).toBe(false);
});

it("still refuses a video without a length or picture", async () => {
  list = [make("broken", "video/webm")];
  await render();
  open();
  await video(".stage", NaN);
  expect(target.textContent).toContain("no readable duration or picture");
  expect(find(".play[aria-label]")).toBeNull();
});
