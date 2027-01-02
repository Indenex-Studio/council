// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import Visuals from "../../../views/Visuals.svelte";
import { api, type Project, type Visual } from "../../api.svelte";
import { projects } from "../../projects.svelte";
import { annotations } from "./annotations";

const id = "paper";
const make = (key: string, mime = "image/png"): Visual => ({
  project_id: id, id: key, caption: key, mime, kind: "progress", file: key + ".png",
  by_label: "Worker", by_backend: "codex", created_at: 1, status: "new", feedback: null, thread_id: null,
});
const still = make("iris");
const clip = make("motion", "video/webm");
let list: Visual[];
let target: HTMLElement;
let component: ReturnType<typeof mount>;
const writes = ["decisionAnswer", "visualUpload", "visualDelete", "threadCreate", "artifactSave"] as const;
const fetcher = vi.fn<typeof fetch>();
const revoke = vi.fn();
const play = vi.fn(async () => {});
const pause = vi.fn();

vi.mock("../../api.svelte", async original => {
  const module = await original<typeof import("../../api.svelte")>();
  return { ...module, visualUrl: (id: string) => "/api/visual/" + id, onEvent: async () => () => {} };
});

async function render() {
  component = mount(Visuals, { target, props: { project: { id, name: "Paper Garden" } as Project } });
  flushSync();
  await tick();
  await tick();
}
function click(selector: string) {
  const btn = target.querySelector<HTMLButtonElement>(selector)!;
  expect(btn, selector).toBeTruthy();
  btn.click();
  flushSync();
}
function open() { click(".tile .thumb"); }
function loaded() {
  const img = target.querySelector<HTMLImageElement>(".stage img")!;
  Object.defineProperties(img, { naturalWidth: { value: 800 }, naturalHeight: { value: 450 } });
  img.dispatchEvent(new Event("load"));
  flushSync();
}
async function change(next: Visual[]) {
  list = next;
  projects.visualsTick++;
  await tick();
  await tick();
  flushSync();
}
beforeEach(() => {
  list = [still, make("rose"), clip, { ...make("private"), project_id: "another" }];
  target = document.createElement("main");
  document.body.appendChild(target);
  vi.spyOn(api, "visualsList").mockImplementation(async () => list);
  for (const command of writes) vi.spyOn(api, command).mockRejectedValue(new Error("Unexpected write"));
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  Object.assign(URL, { createObjectURL: () => "blob:fixture", revokeObjectURL: revoke });
  Object.assign(HTMLMediaElement.prototype, { play, pause, load: vi.fn() });
  vi.stubGlobal("fetch", fetcher);
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});
afterEach(async () => {
  for (const command of writes) expect(api[command]).not.toHaveBeenCalled();
  await unmount(component);
  target.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
  localStorage.clear();
});

it("opens only this project's media, never writes on read, and compares explicit compatible choices", async () => {
  await render();
  expect(target.querySelectorAll(".tile")).toHaveLength(3);
  open();
  loaded();
  expect(fetcher).not.toHaveBeenCalled();
  expect(localStorage.length).toBe(0);
  click(".mode button:last-child");
  const select = target.querySelector<HTMLSelectElement>(".pick select")!;
  expect([...select.options].map(o => o.value)).toEqual(["", "rose"]);
  select.value = "rose";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
  expect(target.querySelector(".clip img")?.getAttribute("src")).toBe("/api/visual/rose");
  await change([still]);
  expect(target.querySelector(".clip img")).toBeNull();
  expect(target.textContent).toContain("reference is missing or stale");
  await change([{ ...still, created_at: 2 }]);
  expect(target.textContent).toContain("Stale revision");
  expect(target.querySelector(".stage img")).toBeNull();
  await change([]);
  expect(target.textContent).toContain("Media unavailable");
  expect(localStorage.length).toBe(0);
});

it("cancels a pending decoder fetch when a different project media record is selected", async () => {
  list = [clip, still];
  let finish!: (result: Response) => void;
  fetcher.mockReturnValueOnce(new Promise<Response>(r => finish = r));
  await render();
  open();
  const signal = fetcher.mock.calls[0][1]!.signal!;
  click(".records .record:nth-child(2)");
  expect(signal.aborted).toBe(true);
  finish(new Response("late", { headers: { "Content-Type": clip.mime } }));
  await tick();
  expect(target.querySelector("video")).toBeNull();
  expect(play).not.toHaveBeenCalled();
});

it("keeps video paused on read, pauses on hide and releases the URL on close", async () => {
  list = [clip];
  fetcher.mockResolvedValueOnce(new Response("clip", { headers: { "Content-Type": clip.mime } }));
  await render();
  open();
  await vi.waitFor(() => expect(target.querySelector("video")).toBeTruthy());
  const video = target.querySelector("video")!;
  Object.defineProperties(video, { duration: { value: 12 }, videoWidth: { value: 640 }, videoHeight: { value: 360 } });
  video.dispatchEvent(new Event("loadeddata"));
  flushSync();
  expect(play).not.toHaveBeenCalled();
  pause.mockClear();
  window.dispatchEvent(new Event("pagehide"));
  expect(pause).toHaveBeenCalled();
  click(".exit");
  expect(revoke).toHaveBeenCalledWith("blob:fixture");
});

it("does not offer pinning on unreadable, unsupported or missing media", async () => {
  await render();
  open();
  target.querySelector(".stage img")!.dispatchEvent(new Event("error"));
  flushSync();
  expect(target.textContent).toContain("could not be decoded");
  expect(target.querySelector(".addNote")).toBeNull();
  click(".exit");
  await change([make("bad", "text/html")]);
  open();
  expect(target.textContent).toContain("Unsupported media");
  expect(target.querySelector("iframe, .stage img, .addNote")).toBeNull();
});

it("uses the installed T625 store exclusively and disables annotation if absent", async () => {
  await render();
  open();
  loaded();
  if (!annotations) {
    expect(target.textContent).toContain("unavailable in this build");
    expect(target.querySelector(".addNote")).toBeNull();
    return;
  }
  click(".addNote");
  await tick();
  const pin = target.querySelector<HTMLButtonElement>(".placement")!;
  expect(document.activeElement).toBe(pin);
  pin.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  const text = target.querySelector("textarea")!;
  text.value = "Move the flower";
  text.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
  click("form.note [type=submit]");
  const stored = annotations.listDrafts(id).drafts[0];
  expect(stored.target).toMatchObject({ project_id: id, visual_id: still.id, width: 800, commit: null });
  expect(annotations.openDraft(stored.target).view.notes[0]).toMatchObject({ time: null, shape: { x: .51, y: .5 }, text: text.value });
  expect(annotations.listDrafts("another").drafts).toHaveLength(0);
  await change([]);
  expect(target.textContent).toContain("Move the flower");
  expect(target.querySelector(".pin, .addNote")).toBeNull();
});

it("opens an image from a link beside the before it was shared with, and alone once that is gone", async () => {
  list = [{ ...still, before_id: "rose" }, make("rose")];
  component = mount(Visuals, { target, props: { project: { id, name: "Paper Garden" } as Project, open: "iris" } });
  flushSync();
  await tick();
  await tick();
  flushSync();
  expect(target.querySelector(".clip img")?.getAttribute("src")).toBe("/api/visual/rose");
  expect(target.querySelector(".mode button:last-child")?.getAttribute("aria-pressed")).toBe("true");
  // Picking it again in the media list opens the pair again.
  click('.mode button:first-child');
  expect(target.querySelector(".clip img")).toBeNull();
  click('.record[aria-pressed="true"]');
  expect(target.querySelector(".clip img")?.getAttribute("src")).toBe("/api/visual/rose");
  await change([{ ...still, before_id: null }]);
  click('.record[aria-pressed="true"]');
  expect(target.querySelector(".clip img")).toBeNull();
});
