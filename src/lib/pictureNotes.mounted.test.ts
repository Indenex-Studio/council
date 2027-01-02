// @vitest-environment jsdom
// Notes on pictures reach the coordinator, and say so when they haven't.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import Visuals from "../views/Visuals.svelte";
import GalleryNotes from "../views/design/GalleryNotes.svelte";
import { api, type Project, type Visual } from "./api.svelte";
import { Studio } from "./design/studio.svelte";
import { notesMessage, sendNotes } from "./pictureNotes";
import { app } from "./state.svelte";
import { bindVisual, listDrafts, openDraft } from "./ui131/annotations";

vi.mock("./api.svelte", async original => ({
  ...await original<typeof import("./api.svelte")>(), visualUrl: (id: string) => "/api/visual/" + id, onEvent: async () => () => {},
}));

let n = 0;
let project: Project;
let stone: Visual;
let target: HTMLElement;
let component: ReturnType<typeof mount>;
const size = { width: 800, height: 400 };
const at = { kind: "point" as const, x: .25, y: .5 };
const send = vi.spyOn(api, "projectChatSend");
const upload = vi.spyOn(api, "chatImageAdd");

const settle = async () => { for (let i = 0; i < 6; i++) await new Promise(r => setTimeout(r)); await tick(); flushSync(); };
const button = (name: string) => [...target.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent!.trim() === name);
async function click(name: string) { expect(button(name), name).toBeTruthy(); button(name)!.click(); await settle(); }
async function type(label: string, text: string) {
  const field = target.querySelector<HTMLTextAreaElement>(`textarea[aria-label="${label}"]`)!;
  field.value = text;
  field.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
}
async function open() {
  component = mount(Visuals, { target, props: { project } });
  await settle();
  target.querySelector<HTMLButtonElement>(".tile .thumb")!.click();
  await settle();
  const img = target.querySelector<HTMLImageElement>(".stage img")!;
  Object.defineProperties(img, { naturalWidth: { value: size.width }, naturalHeight: { value: size.height } });
  img.dispatchEvent(new Event("load"));
  await settle();
}
const draft = () => openDraft(bindVisual(project.id, stone, size));

beforeEach(() => {
  project = { id: "p" + ++n, name: "P", coordinator_account_id: "lead", reviewer_account_id: null, both_reply: false } as Project;
  stone = { id: "stone", project_id: project.id, thread_id: null, kind: "concept", caption: "Mountain stone", file: "s.png", mime: "image/png",
    by_label: "W", by_backend: "claude", status: "new", feedback: null, created_at: 1 };
  target = document.body.appendChild(document.createElement("main"));
  vi.spyOn(api, "visualsList").mockImplementation(async () => [stone]);
  send.mockReset().mockResolvedValue(undefined);
  upload.mockReset().mockResolvedValue("copy");
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  HTMLElement.prototype.scrollIntoView = vi.fn();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("fetch", vi.fn(async () => new Response("png")));
  vi.stubGlobal("createImageBitmap", vi.fn(async () => ({ ...size, close() {} })));
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(new Proxy({}, { get: () => () => {}, set: () => true }) as never);
  vi.spyOn(HTMLCanvasElement.prototype, "toDataURL").mockReturnValue("data:image/jpeg;base64,AA==");
});
afterEach(async () => {
  await unmount(component);
  target.remove();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it("sends the note being written, with its place and a marked copy, and leaves other drafts alone", async () => {
  draft().add({ time: null, shape: at, text: "An older draft" });
  await open();
  await click("Add note");
  await type("Note", "Too smooth");
  await click("Send to coordinator");
  expect(send).toHaveBeenCalledExactlyOnceWith(project.id,
    'My note on the picture "Mountain stone" (media ID stone). The numbers on the attached copy show where.\n\n2. (50% from the left, 50% from the top) Too smooth',
    ["copy"], ["lead", null, false], expect.stringMatching(/^[0-9a-f]{32}$/));
  expect(target.textContent).toContain("Sent to the coordinator");
  expect(draft().view.notes.map(x => !!x.sent_at)).toEqual([false, true]);
  // The older one has its own button.
  await click("Send note to coordinator");
  expect(send.mock.calls[1][1]).toContain("1. (25% from the left, 50% from the top) An older draft");
  expect(listDrafts(project.id).drafts[0]).toMatchObject({ notes: 2, unsent: 0 });
  expect(button("Send note to coordinator")).toBeUndefined();
});

it("keeps a note that wasn't delivered, and tries again with the same ID and attachment", async () => {
  await open();
  await click("Add note");
  await type("Note", "Too dark");
  send.mockRejectedValueOnce(Error("connection lost"));
  await click("Send to coordinator");
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("Not sent. connection lost");
  expect(draft().view.notes[0].sent_at).toBeUndefined();
  await click("Send note to coordinator");
  expect(send.mock.calls[1]).toEqual(send.mock.calls[0]);
  expect(upload).toHaveBeenCalledTimes(1);
  expect(draft().view.notes[0].sent_at).toBeTruthy();
});

it("sends the words when the copy of the picture can't be made", async () => {
  vi.stubGlobal("createImageBitmap", vi.fn(async () => { throw Error("no"); }));
  draft().add({ time: null, shape: at, text: "Too dark" });
  await open();
  await click("Send note to coordinator");
  expect(send.mock.calls[0].slice(1, 3)).toEqual(['My note on the picture "Mountain stone" (media ID stone).\n\n1. (25% from the left, 50% from the top) Too dark', []]);
});

it("points out notes an older Council never sent, also when their picture is gone", async () => {
  // Written by 0.14.2: no sent_at.
  const key = `council.annotations:${project.id}/stone/`;
  const note = { id: "old", time: null, shape: at, text: "More cracks", created_at: 1, updated_at: 1 };
  localStorage.setItem(key, JSON.stringify({ v: 1, target: { project_id: project.id, visual_id: "stone", mime: "image/png", created_at: 1, commit: null, ...size }, notes: [note], undo: [] }));
  vi.spyOn(api, "visualsList").mockResolvedValue([]);
  component = mount(Visuals, { target, props: { project } });
  await settle();
  expect(target.textContent).toContain("1 note hasn't been sent to the coordinator");
  expect(target.querySelector<HTMLDetailsElement>(".drafts")!.open).toBe(true);
  target.querySelector<HTMLButtonElement>(".drafts button")!.click();
  await settle();
  await click("Send note to coordinator");
  expect(send.mock.calls[0].slice(1, 3)).toEqual(["My note on the picture (media ID stone).\n\n1. (25% from the left, 50% from the top) More cracks", []]);
  expect(JSON.parse(localStorage.getItem(key)!).notes[0].sent_at).toBeTruthy();
});

it("says why nothing can be sent without a coordinator, and still keeps drafts", async () => {
  project.coordinator_account_id = null;
  await open();
  await click("Add note");
  await type("Note", "Later");
  expect(button("Send to coordinator")!.disabled).toBe(true);
  expect(target.textContent).toContain("no coordinator");
  await click("Keep draft");
  expect(draft().view.notes).toHaveLength(1);
  expect(send).not.toHaveBeenCalled();
});

it("needs sending again after a change, and never marks a change made while it was on its way", () => {
  component = mount(Visuals, { target, props: { project } });
  const d = draft();
  const id = d.add({ time: null, shape: at, text: "one" });
  const [first] = d.view.notes;
  d.update(id, { text: "two" });
  d.markSent([first]);
  expect(d.view.notes[0].sent_at).toBeUndefined();
  d.markSent(d.view.notes);
  expect(d.view.notes[0].sent_at).toBeTruthy();
  d.update(id, { text: "three" });
  expect(d.view.notes[0].sent_at).toBeUndefined();
  d.undo();
  expect(d.view.notes[0]).toMatchObject({ text: "two", sent_at: expect.any(Number) });
  // Once a later wording was sent, going back to this one isn't what the coordinator has.
  d.update(id, { text: "four" });
  d.markSent(d.view.notes);
  d.undo();
  expect(d.view.notes[0].text).toBe("two");
  expect(d.view.notes[0].sent_at).toBeUndefined();
});

it("starts a new message once Council says the first one can't be repeated", async () => {
  draft().add({ time: null, shape: at, text: "Too dark" });
  await open();
  send.mockRejectedValueOnce(Error("connection lost"));
  await click("Send note to coordinator");
  send.mockRejectedValueOnce("Message, attachments or recipients changed. Check delivery history before sending again.");
  await click("Send note to coordinator");
  expect(target.textContent).toContain("Check delivery history");
  await click("Send note to coordinator");
  const ids = send.mock.calls.map(c => c[4]);
  expect(ids[1]).toBe(ids[0]);
  expect(ids[2]).not.toBe(ids[0]);
});

it("lets only the user's own words choose the second seat, and says who got it", async () => {
  project.reviewer_account_id = "second";
  app.accounts = [{ id: "second", name: "Codex" }] as never;
  const about = { name: 'the picture "By @Codex for @reviewer"', notes: [{ number: 1, text: "Too dark" }] };
  component = mount(Visuals, { target, props: { project } });
  expect(await sendNotes(project, about)).toContain("Sent to the coordinator");
  expect(send.mock.calls[0][1]).toContain('"By Codex for reviewer"');
  expect(await sendNotes(project, { ...about, notes: [{ number: 1, text: "@codex look" }] })).toContain("Sent to the reviewer");
  project.both_reply = true;
  expect(await sendNotes(project, { ...about, notes: [{ number: 1, text: "@codex look" }] })).toContain("Sent to the coordinator");
  app.accounts = [];
});

it("names the moment of a video", () => {
  component = mount(Visuals, { target, props: { project } });
  expect(notesMessage({ name: "the video", notes: [{ number: 1, text: "a\nb", time: 12.5, at }, { number: 2, text: "c", time: 0 }] }, false))
    .toBe("My notes on the video.\n\n1. (at 00:12.500, 25% from the left, 50% from the top) a\n   b\n2. (at 00:00.000) c");
});

it("sends notes from the Design Studio's pictures, and keeps the import an older one was written on", async () => {
  const studio = new Studio(project.id);
  studio.snapshot = { revision: "r2" } as never;
  const old = { id: "old", kind: "note", subject: "m", revision: "r1", data: { text: "Old" }, by: "You", created_at: 1, updated_at: 1 };
  studio.state = { ...studio.state, entries: [old] as never };
  vi.spyOn(api, "designMedia").mockResolvedValue("data:image/png;base64,AA==");
  const save = vi.spyOn(api, "designEntrySave").mockImplementation(async (_, e) => ({ ...e, id: e.id ?? "new", by: "You", created_at: 2, updated_at: 2 }) as never);
  component = mount(GalleryNotes, { target, props: { studio, project, media: { id: "m", kind: "image", title: "Stone", path: "art/stone.png" } as never, time: 0, onseek: () => {} } });
  await type("New note", "Rougher");
  target.querySelector<HTMLButtonElement>("form .primary")!.click();
  await settle();
  expect(send.mock.calls[0].slice(1, 3)).toEqual(['My note on the picture "Stone" in the Design Studio (art/stone.png). A copy is attached.\n\n1. Rougher', ["copy"]]);
  expect(save).toHaveBeenLastCalledWith(project.id, expect.objectContaining({ id: "new", data: { text: "Rougher", sent: expect.any(Number) } }));
  target.querySelector<HTMLButtonElement>("li .foot button")!.click();
  await settle();
  expect(send.mock.calls[1].slice(1, 3)).toEqual(['My note on the picture "Stone" in the Design Studio (art/stone.png, written on an earlier import).\n\n1. Old', []]);
  expect(save).toHaveBeenLastCalledWith(project.id, expect.objectContaining({ id: "old", revision: "r1" }));
  // "Only save" tells nobody.
  await type("New note", "For me");
  await click("Only save");
  expect(send).toHaveBeenCalledTimes(2);
});
