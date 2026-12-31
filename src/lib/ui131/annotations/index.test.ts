// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Visual } from "../../api.svelte";
import * as annotations from "./index";
import type { MediaTarget, Shape } from "./index";

type Module = typeof annotations;
let a: Module;
let forgetHistory: typeof import("../../historyCache").forgetHistory;

const A = "a".repeat(40);
const B = "b".repeat(40);
const SIZE = { width: 1600, height: 900 };
const pin = (x = 0.68, y = 0.32): Shape => ({ kind: "point", x, y });
const visual = (over: Partial<Visual> = {}): Visual => ({
  id: "v1", project_id: "p1", thread_id: null, kind: "progress", caption: "private caption", file: "v1.mp4", mime: "video/mp4",
  by_label: "W", by_backend: "claude", status: "new", feedback: null, created_at: 1000, ...over,
});
const target = (over: Partial<Visual> = {}, commit: string | null = A) => {
  const v = visual(over);
  return a.bindVisual(v.project_id, v, SIZE, commit);
};
const code = (run: () => unknown) => {
  try { run(); } catch (e) { return (e as annotations.AnnotationError).code; }
  return "accepted";
};
/** A new window on the same storage. */
async function restart() {
  vi.resetModules();
  a = await import("./index");
  ({ forgetHistory } = await import("../../historyCache"));
}
const keys = () => Array.from({ length: localStorage.length }, (_, i) => localStorage.key(i)!);

beforeEach(async () => {
  localStorage.clear();
  await restart();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

// ---- Coordinates

it("maps points through letterbox bars, pillarbox bars, offsets and any size", () => {
  const wide = { x: 10, y: 20, width: 800, height: 600 }; // 16:9 in 4:3: 75 px bars above and below
  expect(a.contentBox(wide, SIZE)).toEqual({ x: 10, y: 95, width: 800, height: 450 });
  expect(a.toMedia({ x: 410, y: 320 }, wide, SIZE)).toEqual({ x: 0.5, y: 0.5 });
  expect(a.toMedia({ x: 410, y: 94 }, wide, SIZE)).toBeNull();
  expect(a.toMedia({ x: 410, y: 94 }, wide, SIZE, true)).toEqual({ x: 0.5, y: 0 });
  const tall = { width: 900, height: 1600 };
  const square = { x: 0, y: 0, width: 1600, height: 1600 }; // 350 px bars left and right
  expect(a.toMedia({ x: 349, y: 5 }, square, tall)).toBeNull();
  expect(a.toMedia({ x: 350, y: 0 }, square, tall)).toEqual({ x: 0, y: 0 });
  expect(a.toMedia({ x: 1250, y: 1600 }, square, tall)).toEqual({ x: 1, y: 1 });

  for (const box of [wide, square, { x: -33.5, y: 7.25, width: 411, height: 97 }]) for (const media of [SIZE, tall, { width: 1, height: 1 }]) {
    const at = a.toView(pin(), box, media)!;
    const back = a.toMedia(at, box, media)!;
    expect(back.x).toBeCloseTo(0.68, 10);
    expect(back.y).toBeCloseTo(0.32, 10);
  }
});

it("draws a dragged rectangle the same whichever corner came first", () => {
  const rect = a.rectBetween({ x: 0.75, y: 0.5 }, { x: 0.25, y: 0.25 });
  expect(rect).toEqual(a.rectBetween({ x: 0.25, y: 0.25 }, { x: 0.75, y: 0.5 }));
  expect(a.toView(rect, { x: 0, y: 0, width: 1600, height: 1000 }, SIZE)).toEqual({ x: 400, y: 275, width: 800, height: 225 });
});

it("has no coordinates before the element and media have a size", () => {
  const box = { x: 0, y: 0, width: 100, height: 100 };
  for (const [e, m] of [[box, { width: 0, height: 0 }], [{ ...box, width: 0 }, SIZE], [{ ...box, x: NaN }, SIZE], [box, { width: Infinity, height: 1 }]] as const) {
    expect(a.contentBox(e, m)).toBeNull();
    expect(a.toMedia({ x: 1, y: 1 }, e, m, true)).toBeNull();
    expect(a.toView(pin(), e, m)).toBeNull();
  }
  expect(a.toMedia({ x: NaN, y: 1 }, box, SIZE, true)).toBeNull();
});

// ---- Binding

it("binds only complete, supported media of the open project", () => {
  expect(code(() => a.bindVisual("p2", visual(), SIZE))).toBe("project");
  expect(code(() => target({ mime: "model/gltf-binary" }))).toBe("unsupported");
  expect(code(() => target({}, "abc1234"))).toBe("invalid");
  expect(code(() => a.bindVisual("p1", visual(), { width: 0, height: 0 }))).toBe("invalid");
  expect(code(() => target({ id: "../v" }))).toBe("invalid");
  expect(target()).toEqual({ project_id: "p1", visual_id: "v1", mime: "video/mp4", created_at: 1000, commit: A, ...SIZE });
});

it("tells current, stale, unavailable and unknown media apart", () => {
  const t = target();
  const now = { commit: A, size: SIZE };
  expect(a.mediaState(t, [visual()], now)).toBe("current");
  expect(a.mediaState(t, null, now)).toBe("unknown");
  expect(a.mediaState(t, [], now)).toBe("unavailable");
  expect(a.mediaState(t, [visual({ project_id: "p2" })], now)).toBe("unavailable");
  expect(a.mediaState(t, [visual()], { ...now, loadFailed: true })).toBe("unavailable");
  expect(a.mediaState(t, [visual()], { commit: B })).toBe("stale");
  expect(a.mediaState(t, [visual()], { commit: null })).toBe("stale");
  expect(a.mediaState(t, [visual()], { commit: A, size: { width: 800, height: 450 } })).toBe("stale");
  expect(a.mediaState(t, [visual({ created_at: 1001 })], now)).toBe("stale");
});

// ---- Drafts

it("keeps projects, media, commits and frame times apart across a restart", async () => {
  const time = 1 / 30; // must come back exactly, or a seek can land on the frame before
  const first = a.openDraft(target());
  first.add({ time, shape: pin(), text: "A early" });
  first.add({ time: 4.25, shape: a.rectBetween({ x: 0, y: 0 }, { x: 1, y: 1 }), text: "A late" });
  a.openDraft(target({}, B)).add({ time, shape: pin(), text: "B" });
  a.openDraft(target({}, null)).add({ time, shape: pin(), text: "no commit" });
  a.openDraft(target({ id: "v2" })).add({ time, shape: pin(), text: "v2" });
  a.openDraft(target({ project_id: "p2" })).add({ time, shape: pin(), text: "p2" });
  const before = first.view.notes;

  await restart();
  expect(a.openDraft(target()).view).toMatchObject({ saved: true, problem: null, stale: false, canUndo: true });
  expect(a.openDraft(target()).view.notes).toEqual(before);
  expect(before.map(n => n.time)).toEqual([time, 4.25]);
  for (const [t, text] of [[target({}, B), "B"], [target({}, null), "no commit"], [target({ id: "v2" }), "v2"], [target({ project_id: "p2" }), "p2"]] as const)
    expect(a.openDraft(t).view.notes.map(n => n.text)).toEqual([text]);
  expect(a.listDrafts("p1").drafts).toHaveLength(4);
  expect(a.listDrafts("p2").drafts.map(d => d.target.project_id)).toEqual(["p2"]);
  expect(a.listDrafts("p").drafts).toEqual([]);
});

it("stores no caption, file name or address, and opening writes nothing", () => {
  const set = vi.spyOn(Storage.prototype, "setItem");
  const remove = vi.spyOn(Storage.prototype, "removeItem");
  const fetched = vi.fn();
  vi.stubGlobal("fetch", fetched);
  const draft = a.openDraft(target());
  a.openDraft(target());
  a.listDrafts("p1");
  expect(set).not.toHaveBeenCalled();
  expect(remove).not.toHaveBeenCalled();
  draft.add({ time: 1, shape: pin(), text: "note" });
  expect(localStorage.getItem(keys()[0])).not.toMatch(/caption|v1\.mp4|council-visual|data:|blob:/);
  expect(fetched).not.toHaveBeenCalled();
});

it("undoes add, move, reword and delete one at a time, also after a restart", async () => {
  let draft = a.openDraft(target());
  const one = draft.add({ time: 1, shape: pin(), text: "one" });
  const two = draft.add({ time: 2, shape: pin(), text: "two" });
  draft.update(one, { shape: pin(0.1, 0.2) });
  draft.update(one, { text: "ONE" });
  draft.update(one, { text: "ONE" }); // no change, no step
  draft.remove(one);
  expect(draft.view.notes.map(n => n.id)).toEqual([two]);

  await restart();
  draft = a.openDraft(target());
  const seen = () => draft.view.notes.map(n => [n.text, n.shape.x]);
  draft.undo();
  expect(seen()).toEqual([["ONE", 0.1], ["two", 0.68]]); // back in its place
  draft.undo();
  expect(seen()).toEqual([["one", 0.1], ["two", 0.68]]);
  draft.undo();
  expect(seen()).toEqual([["one", 0.68], ["two", 0.68]]);
  draft.undo();
  draft.undo();
  expect(draft.view).toMatchObject({ notes: [], canUndo: false, saved: true });
  expect(draft.undo()).toBe(false);
});

it("takes back a stretch of typing with one undo", () => {
  const draft = a.openDraft(target());
  const id = draft.add({ time: 1, shape: pin(), text: "start" });
  draft.update(id, { text: "start a" });
  draft.update(id, { text: "start ab" }, true);
  draft.update(id, { text: "start abc" }, true);
  draft.undo();
  expect(draft.view.notes[0].text).toBe("start");
});

it("refuses bad notes and leaves the draft as it was", () => {
  const video = a.openDraft(target());
  const id = video.add({ time: 1, shape: pin(), text: "ok" });
  const before = video.view.notes;
  for (const shape of [pin(-0.1), pin(1.01), pin(NaN), { kind: "rect", x: 0.5, y: 0, width: 0.6, height: 1 }, { kind: "rect", x: 0, y: 0, width: 0, height: 1 }, { kind: "blob", x: 0, y: 0 }] as Shape[])
    expect(code(() => video.add({ time: 1, shape }))).toBe("invalid");
  for (const time of [null, -1, NaN, Infinity]) expect(code(() => video.add({ time, shape: pin() }))).toBe("invalid");
  expect(code(() => video.update(id, { text: "x".repeat(a.LIMITS.text + 1) }))).toBe("limit");
  expect(code(() => video.update("other", { text: "x" }))).toBe("missing");
  expect(code(() => video.remove("other"))).toBe("missing");
  expect(video.view.notes).toBe(before);
  const image = a.openDraft(target({ id: "i1", mime: "image/png" }));
  expect(code(() => image.add({ time: 0, shape: pin() }))).toBe("invalid");
  image.add({ time: null, shape: pin() });
  expect(image.view.notes).toHaveLength(1);
});

it("bounds notes and undo steps, and never drops a note", () => {
  const draft = a.openDraft(target());
  for (let i = 0; i < a.LIMITS.notes; i++) draft.add({ time: i, shape: pin() });
  expect(code(() => draft.add({ time: 0, shape: pin() }))).toBe("limit");
  let steps = 0;
  while (draft.undo()) steps++;
  expect(steps).toBe(a.LIMITS.undo);
  expect(draft.view.notes).toHaveLength(a.LIMITS.notes - a.LIMITS.undo);
});

it("deletes only its own draft", () => {
  const mine = a.openDraft(target());
  mine.add({ time: 1, shape: pin() });
  const other = a.openDraft(target({}, B));
  other.add({ time: 1, shape: pin() });
  localStorage.setItem("council.settingsTab", "routing");
  mine.discard();
  expect(mine.view).toMatchObject({ notes: [], canUndo: false, saved: true });
  expect(keys().sort()).toEqual([`council.annotations:p1/v1/${B}`, "council.settingsTab"].sort());
  mine.add({ time: 1, shape: pin() });
  expect(mine.view.saved).toBe(true);
});

it("adds nothing to a revision whose media changed, but still opens and trims its notes", async () => {
  const id = a.openDraft(target()).add({ time: 1, shape: pin(), text: "old" });
  await restart();
  const draft = a.openDraft(a.bindVisual("p1", visual(), { width: 800, height: 600 }, A));
  expect(draft.view).toMatchObject({ stale: true, target: SIZE });
  expect(code(() => draft.add({ time: 1, shape: pin() }))).toBe("stale");
  draft.remove(id);
  expect(draft.view.notes).toEqual([]);
});

// ---- Storage trouble

it("keeps edits in memory while storage is unavailable and saves them on retry", () => {
  const get = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new DOMException("denied", "SecurityError"); });
  const draft = a.openDraft(target());
  expect(draft.view).toMatchObject({ saved: true, problem: "unavailable" });
  draft.add({ time: 1, shape: pin(), text: "kept" });
  expect(draft.view).toMatchObject({ saved: false, problem: "unavailable" });
  expect(draft.retry()).toBe(false);
  expect(code(() => draft.discard())).toBe("unavailable");
  expect(a.openDraft(target()).view.notes[0].text).toBe("kept"); // a remounted view
  expect(a.listDrafts("p1").drafts).toMatchObject([{ notes: 1, saved: false }]);
  get.mockRestore();
  expect(draft.retry()).toBe(true);
  expect(draft.view).toMatchObject({ saved: true, problem: null });
});

it("works without any storage at all", () => {
  vi.stubGlobal("localStorage", undefined);
  const draft = a.openDraft(target());
  draft.add({ time: 1, shape: pin() });
  expect(draft.view).toMatchObject({ saved: false, problem: "unavailable" });
  expect(a.listDrafts("p1")).toMatchObject({ available: false, drafts: [{ notes: 1 }] });
});

it("doesn't replace stored notes it couldn't read at first", async () => {
  a.openDraft(target()).add({ time: 1, shape: pin(), text: "stored" });
  await restart();
  const get = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new Error("denied"); });
  const draft = a.openDraft(target());
  draft.add({ time: 2, shape: pin(), text: "new" });
  get.mockRestore();
  expect(draft.retry()).toBe(false);
  expect(draft.view.problem).toBe("conflict");
  expect(localStorage.getItem(keys()[0])).toContain("stored");
});

it("reports a full store, keeps the edit, and gives up undo steps before notes", async () => {
  const set = vi.spyOn(Storage.prototype, "setItem");
  set.mockImplementation(() => { throw new DOMException("quota", "QuotaExceededError"); });
  const draft = a.openDraft(target());
  const id = draft.add({ time: 1, shape: pin(), text: "kept" });
  expect(draft.view).toMatchObject({ saved: false, problem: "full" });
  set.mockRestore();
  expect(draft.retry()).toBe(true);

  // The shared cap, reached by other drafts: the note fits only without its undo step.
  draft.update(id, { text: "x".repeat(4000) });
  draft.update(id, { text: "y".repeat(4000) });
  const own = `council.annotations:p1/v1/${A}`;
  const filler = "council.annotations:p9/v/";
  localStorage.setItem(filler, "z".repeat(a.LIMITS.stored - filler.length - own.length - 6000));
  draft.update(id, { text: "last" + "y".repeat(3000) });
  expect(draft.view).toMatchObject({ saved: true, canUndo: true });
  draft.add({ time: 2, shape: pin(), text: "w".repeat(4000) });
  expect(draft.view).toMatchObject({ saved: false, problem: "full" });
  expect(draft.view.notes).toHaveLength(2);
  await restart();
  expect(a.openDraft(target()).view).toMatchObject({ canUndo: false, notes: [{ id }] });
});

it("leaves damaged, foreign and newer records alone until the user decides", async () => {
  a.openDraft(target()).add({ time: 1, shape: pin(), text: "mine" });
  const key = keys()[0];
  const good = JSON.parse(localStorage.getItem(key)!);
  const swap = (change: (s: typeof good) => void) => { const s = structuredClone(good); change(s); return JSON.stringify(s); };
  const bad = [
    "", "{", "null", "[]", swap(s => { s.v = 2; }), swap(s => { s.target.project_id = "p2"; }), swap(s => { s.target.commit = B; }),
    swap(s => { s.notes[0].shape.x = 2; }), swap(s => { s.notes[0].time = null; }), swap(s => { s.notes.push(s.notes[0]); }),
    swap(s => { s.notes = [null]; }), swap(s => { s.undo = [{ id: "q", index: -1, note: null }]; }),
    swap(s => { s.notes[0].text = "x".repeat(5000); }),
  ];
  for (const raw of bad) {
    localStorage.setItem(key, raw);
    await restart();
    const draft = a.openDraft(target());
    expect(draft.view, raw).toMatchObject({ notes: [], problem: "unreadable" });
    expect(a.listDrafts("p1")).toMatchObject({ drafts: [], unreadable: [key] });
    draft.add({ time: 3, shape: pin(), text: "new" });
    expect(draft.view).toMatchObject({ saved: false, problem: "unreadable" });
    expect(localStorage.getItem(key)).toBe(raw);
    expect(code(() => draft.resolve("stored"))).toBe("unreadable");
    expect(code(() => draft.discard())).toBe("unreadable");
    expect(draft.view.notes).toHaveLength(1);
    draft.resolve("mine");
    expect(draft.view).toMatchObject({ saved: true, problem: null });
  }
});

it("stops when another window changed the draft, and follows the user's choice", async () => {
  const here = a.openDraft(target());
  here.add({ time: 1, shape: pin(), text: "shared" });
  await restart();
  const there = a.openDraft(target());
  there.add({ time: 2, shape: pin(), text: "theirs" });
  here.add({ time: 3, shape: pin(), text: "ours" });
  const texts = (d: typeof here) => d.view.notes.map(n => n.text);
  expect(here.view).toMatchObject({ saved: false, problem: "conflict" });
  expect(texts(here)).toEqual(["shared", "ours"]);
  expect(code(() => here.discard())).toBe("conflict");
  here.resolve("mine");
  expect(here.view).toMatchObject({ saved: true, problem: null });
  there.add({ time: 4, shape: pin(), text: "late" });
  expect(there.view.problem).toBe("conflict");
  there.resolve("stored");
  expect(texts(there)).toEqual(["shared", "ours"]);
  // Nothing unsaved here: opening it again picks the other window's edit up.
  here.add({ time: 5, shape: pin(), text: "more" });
  expect(texts(a.openDraft(target()))).toEqual(["shared", "ours", "more"]);
});

it("tells subscribers about every change until they leave", () => {
  const draft = a.openDraft(target());
  const seen: number[] = [];
  const leave = draft.subscribe(v => seen.push(v.notes.length));
  draft.add({ time: 1, shape: pin() });
  draft.undo();
  leave();
  draft.add({ time: 1, shape: pin() });
  expect(seen).toEqual([0, 1, 0]);
});

it("deletes a project's notes with the project, for good, and nothing on unpairing", () => {
  const gone = a.openDraft(target());
  gone.add({ time: 1, shape: pin() });
  const empty = a.openDraft(target({ id: "v3" }));
  const kept = a.openDraft(target({ project_id: "p10" })); // lets go of the empty draft, and "p1" is its prefix
  kept.add({ time: 1, shape: pin() });
  const t: MediaTarget = target();
  forgetHistory(null);
  forgetHistory({ kind: "thread", id: "p1" });
  expect(a.listDrafts("p1").drafts).toHaveLength(1);
  forgetHistory({ kind: "project", id: "p1" });
  expect(gone.view.notes).toEqual([]);
  for (const d of [gone, empty]) expect(code(() => d.add({ time: 1, shape: pin() }))).toBe("removed");
  expect(code(() => a.openDraft(t))).toBe("removed");
  expect(keys()).toEqual([`council.annotations:p10/v1/${A}`]);
});

// ---- Review findings on 93da69bf

it("rejects an undo history that would move a note to another frame, overfill the draft or not fit the notes", async () => {
  const draft = a.openDraft(target());
  for (let i = 0; i < a.LIMITS.notes; i++) draft.add({ time: i, shape: pin(), text: `n${i}` });
  const key = keys()[0];
  const good = JSON.parse(localStorage.getItem(key)!);
  const first = good.notes[0];
  const histories = {
    "another frame": [{ id: first.id, index: 0, note: { ...first, time: 99 } }],
    "a 201st note": [{ id: "extra", index: 0, note: { ...first, id: "extra" } }],
    "an unknown note": [{ id: "nobody", index: 0, note: null }],
    "another place": [{ id: first.id, index: 5, note: { ...first, text: "x" } }],
    // Only the second undo goes wrong.
    "an older bad step": [{ id: first.id, index: 0, note: { ...first, time: 99 } }, { id: first.id, index: 0, note: { ...first, text: "x" } }],
  };
  for (const [name, undo] of Object.entries(histories)) {
    const raw = JSON.stringify({ ...good, undo });
    localStorage.setItem(key, raw);
    await restart();
    const opened = a.openDraft(target());
    expect(opened.view, name).toMatchObject({ problem: "unreadable", canUndo: false });
    expect(opened.undo(), name).toBe(false);
    expect(localStorage.getItem(key), name).toBe(raw);
  }
});

it("can read back every state real editing leaves, at the note limit too", async () => {
  let draft = a.openDraft(target());
  for (let i = 0; i < a.LIMITS.notes; i++) draft.add({ time: i, shape: pin(), text: `n${i}` });
  const start = draft.view.notes;
  draft.remove(start[3].id);
  draft.update(start[4].id, { text: "moved" });
  draft.update(start[4].id, { shape: pin(0, 1) }, true);
  draft.remove(start[199].id);
  draft.add({ time: 7, shape: pin() });
  draft.undo();
  draft.add({ time: 8, shape: pin() });
  for (let undone = 0; undone < 5; undone++) {
    await restart();
    draft = a.openDraft(target());
    expect(draft.view.problem).toBeNull();
    if (undone < 4) expect(draft.undo()).toBe(true);
  }
  expect(draft.view.notes).toEqual(start);
});

it("sees that reopened media changed even when storage can't be read or the record is damaged", () => {
  const other = () => a.bindVisual("p1", visual(), { width: 800, height: 600 }, A);
  const draft = a.openDraft(target());
  draft.add({ time: 1, shape: pin(), text: "old" });
  const key = keys()[0];
  const raw = localStorage.getItem(key)!;
  const get = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new Error("denied"); });
  expect(a.openDraft(other()).view).toMatchObject({ stale: true, saved: true, problem: "unavailable", target: SIZE });
  expect(code(() => draft.add({ time: 1, shape: pin() }))).toBe("stale");
  expect(a.openDraft(target()).view.stale).toBe(false);
  // A draft nothing was read into or written to has no old media to differ from.
  a.openDraft(target({ id: "v2" }));
  expect(a.openDraft(a.bindVisual("p1", visual({ id: "v2" }), { width: 8, height: 6 }, A)).view).toMatchObject({ stale: false, target: { width: 8 } });
  get.mockRestore();
  localStorage.setItem(key, "{");
  expect(a.openDraft(other()).view).toMatchObject({ stale: true, problem: "unreadable" });
  localStorage.setItem(key, raw);
  expect(draft.retry()).toBe(true);
  expect(draft.view).toMatchObject({ stale: true, problem: null });
});

it("retry reads the saved notes after a failed first read, and says whether that worked", async () => {
  a.openDraft(target()).add({ time: 1, shape: pin(), text: "stored" });
  await restart();
  const get = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new Error("denied"); });
  const draft = a.openDraft(target());
  const seen: number[] = [];
  draft.subscribe(v => seen.push(v.notes.length));
  expect(draft.retry()).toBe(false);
  expect(draft.view.problem).toBe("unavailable");
  get.mockRestore();
  expect(draft.retry()).toBe(true);
  expect(draft.view).toMatchObject({ saved: true, problem: null, notes: [{ text: "stored" }] });
  expect(seen).toEqual([0, 0, 1]);

  localStorage.setItem(keys()[0], "{");
  await restart();
  expect(a.openDraft(target()).retry()).toBe(false);
});

it("lists deletions that aren't saved and drafts that only hold undo steps", async () => {
  let draft = a.openDraft(target());
  const id = draft.add({ time: 1, shape: pin(), text: "x".repeat(4000) });
  const get = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => { throw new Error("denied"); });
  draft.remove(id);
  expect(a.listDrafts("p1")).toMatchObject({ available: false, drafts: [{ notes: 0, canUndo: true, saved: false }] });
  get.mockRestore();
  // Storage still has the note; the list shows the newer deletion, not nothing and not the old note.
  expect(a.listDrafts("p1").drafts).toMatchObject([{ notes: 0, saved: false }]);
  expect(draft.retry()).toBe(true);

  await restart();
  const [found] = a.listDrafts("p1").drafts;
  expect(found).toMatchObject({ notes: 0, canUndo: true, saved: true });
  expect(found.updated_at).toBeGreaterThan(0);
  draft = a.openDraft(found.target);
  draft.undo();
  expect(draft.view.notes).toHaveLength(1);
  draft.remove(id);
  draft.discard();
  expect(keys()).toEqual([]);
  expect(a.listDrafts("p1").drafts).toEqual([]);
});

it("stores nothing for a draft with neither notes nor undo steps", () => {
  const draft = a.openDraft(target());
  draft.add({ time: 1, shape: pin() });
  draft.undo();
  expect(keys()).toEqual([]);
  expect(draft.view).toMatchObject({ saved: true, problem: null });
  draft.add({ time: 1, shape: pin() });
  expect(draft.view.saved).toBe(true);
  expect(keys()).toHaveLength(1);
});

it("deletes a damaged draft on request, only in its own project and only while it is damaged", () => {
  const key = `council.annotations:p1/gone/${A}`;
  localStorage.setItem(key, "{");
  a.openDraft(target()).add({ time: 1, shape: pin() });
  const good = keys().find(k => k !== key)!;
  expect(a.listDrafts("p1").unreadable).toEqual([key]);
  expect(code(() => a.discardUnreadable("p2", key))).toBe("project");
  expect(code(() => a.discardUnreadable("p1", good))).toBe("conflict");
  a.discardUnreadable("p1", key);
  expect(keys()).toEqual([good]);
});
