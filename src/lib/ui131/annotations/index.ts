// Private frame notes on a project's visuals: the data, where it is kept and how points map to pixels.
// No UI here. How to use it: docs/ui131-annotations.md.
//
// Notes stay in this window's localStorage. Nothing here calls Council, so opening or editing a draft can't
// share it, answer a sign-off or change the media. The view sends them (lib/pictureNotes.ts) and then calls markSent.
import type { Decision, Project, Visual } from "../../api.svelte";
import { onForget } from "../../historyCache";

export const LIMITS = {
  notes: 200,
  /** Characters in one note. */
  text: 4000,
  /** Undo steps kept per draft. Older steps go first; the notes themselves never do. */
  undo: 50,
  /** Characters all drafts together may take, so notes can't crowd out Council's other saved preferences. */
  stored: 1024 * 1024,
} as const;

export type ErrorCode = "invalid" | "limit" | "unsupported" | "project" | "stale" | "missing" | "conflict" | "unreadable" | "unavailable" | "removed";

/** Refused before anything changed. A failed save isn't thrown; see DraftView.problem. */
export class AnnotationError extends Error {
  constructor(readonly code: ErrorCode, message: string) {
    super(message);
    this.name = "AnnotationError";
  }
}

export interface Size { width: number; height: number }
export interface Point { x: number; y: number }
export interface Box extends Point, Size {}

/** Fractions of the media's own picture, 0 to 1 from its top left. Letterbox bars are never part of it. */
export type Shape = ({ kind: "point" } & Point) | ({ kind: "rect" } & Box);

/**
 * One exact revision. A visual's file never changes under its id, so the id names the pixels and
 * `commit` names the work they were shown for (Decision.signoff_sha), or null outside a sign-off.
 */
export interface MediaTarget extends Size {
  project_id: Project["id"];
  visual_id: Visual["id"];
  mime: Visual["mime"];
  created_at: Visual["created_at"];
  commit: Decision["signoff_sha"];
}

export interface Note {
  id: string;
  /** Seconds, exactly as the player reported the frame. Null for a still image. */
  time: number | null;
  shape: Readonly<Shape>;
  text: string;
  created_at: number;
  updated_at: number;
  /** When the coordinator got it as it reads now. Absent until then, and again after a change. */
  sent_at?: number;
}

/** What `id` was before one change: null means the change added it. */
interface UndoStep { id: string; index: number; note: Readonly<Note> | null }
interface Stored { target: MediaTarget; notes: Readonly<Note>[]; undo: UndoStep[] }

/**
 * Why the notes on screen aren't what is stored. The edits stay in memory in every case.
 * conflict: another window changed the draft. unreadable: damaged, or written by a newer Council.
 */
export type Problem = "unavailable" | "full" | "conflict" | "unreadable";

export interface DraftView {
  readonly target: Readonly<MediaTarget>;
  readonly notes: readonly Readonly<Note>[];
  readonly canUndo: boolean;
  /** False while an edit exists only in memory. */
  readonly saved: boolean;
  readonly problem: Problem | null;
  /** The notes were made on media with other properties than the media given now. No new notes. */
  readonly stale: boolean;
}

// ---- Coordinates

const positive = (n: unknown): n is number => typeof n === "number" && Number.isFinite(n) && n > 0;
const fraction = (n: unknown): n is number => typeof n === "number" && n >= 0 && n <= 1;

/** Where `object-fit: contain` draws the media inside an element. Null until both have a size. */
export function contentBox(element: Box, media: Size): Box | null {
  if (![element.width, element.height, media.width, media.height].every(positive) ||
      ![element.x, element.y].every(Number.isFinite)) return null;
  const scale = Math.min(element.width / media.width, element.height / media.height);
  const width = media.width * scale;
  const height = media.height * scale;
  return { x: element.x + (element.width - width) / 2, y: element.y + (element.height - height) / 2, width, height };
}

/** A pointer position to media fractions. Null on the bars or outside, unless `clamp` (for finishing a drag). */
export function toMedia(point: Point, element: Box, media: Size, clamp = false): Point | null {
  const box = contentBox(element, media);
  if (!box || !Number.isFinite(point.x) || !Number.isFinite(point.y)) return null;
  const at = { x: (point.x - box.x) / box.width, y: (point.y - box.y) / box.height };
  if (clamp) return { x: Math.min(1, Math.max(0, at.x)), y: Math.min(1, Math.max(0, at.y)) };
  return fraction(at.x) && fraction(at.y) ? at : null;
}

/** A shape in the element's coordinates. A point has no width or height. */
export function toView(shape: Shape, element: Box, media: Size): Box | null {
  const box = contentBox(element, media);
  if (!box) return null;
  const { width, height } = shape.kind === "rect" ? shape : { width: 0, height: 0 };
  return { x: box.x + shape.x * box.width, y: box.y + shape.y * box.height, width: width * box.width, height: height * box.height };
}

/** The rectangle between two corners, in either order. */
export function rectBetween(a: Point, b: Point): Shape {
  return { kind: "rect", x: Math.min(a.x, b.x), y: Math.min(a.y, b.y), width: Math.abs(a.x - b.x), height: Math.abs(a.y - b.y) };
}

// ---- Validation. Stored records pass through the same checks as new edits.

const refuse = (code: ErrorCode, message: string): never => { throw new AnnotationError(code, message); };
const isId = (id: unknown): id is string => typeof id === "string" && /^[\w.:-]{1,128}$/.test(id);
const isTime = (n: unknown): n is number => typeof n === "number" && Number.isFinite(n) && n >= 0;
const isVideo = (mime: string) => mime.startsWith("video/");

function validTarget(t: MediaTarget): Readonly<MediaTarget> {
  if (!isId(t.project_id) || !isId(t.visual_id)) refuse("invalid", "This media has no usable project or media ID.");
  if (typeof t.mime !== "string" || !/^(image|video)\/[\w.+-]{1,64}$/.test(t.mime)) refuse("unsupported", "Notes work on images and videos only.");
  if (!isTime(t.created_at)) refuse("invalid", "This media has no usable date.");
  if (t.commit !== null && (typeof t.commit !== "string" || !/^([0-9a-f]{40}|[0-9a-f]{64})$/.test(t.commit)))
    refuse("invalid", "Notes need the full commit ID.");
  if (!positive(t.width) || !positive(t.height)) refuse("invalid", "Wait for the media to load before adding notes.");
  return Object.freeze({
    project_id: t.project_id, visual_id: t.visual_id, mime: t.mime, created_at: t.created_at, commit: t.commit,
    width: t.width, height: t.height,
  });
}

function validShape(s: Shape): Readonly<Shape> {
  if (!fraction(s?.x) || !fraction(s.y)) refuse("invalid", "That spot is outside the picture.");
  if (s.kind === "point") return Object.freeze({ kind: s.kind, x: s.x, y: s.y });
  // Two in-range corners can sum to a hair over 1.
  if (s.kind !== "rect" || !positive(s.width) || !positive(s.height) || s.x + s.width > 1 + 1e-9 || s.y + s.height > 1 + 1e-9)
    refuse("invalid", "That area is empty or outside the picture.");
  const { x, y, width, height } = s as Box;
  return Object.freeze({ kind: "rect", x, y, width, height });
}

function validNote(n: Note, mime: string): Readonly<Note> {
  if (!isId(n?.id) || !isTime(n.created_at) || !isTime(n.updated_at) || (n.sent_at !== undefined && !isTime(n.sent_at))) refuse("invalid", "That note is damaged.");
  if (isVideo(mime) ? !isTime(n.time) : n.time !== null)
    refuse("invalid", isVideo(mime) ? "A note on a video needs the time of its frame." : "A note on an image has no time.");
  if (typeof n.text !== "string") refuse("invalid", "That note has no text.");
  if (n.text.length > LIMITS.text) refuse("limit", `A note can have at most ${LIMITS.text} characters.`);
  return Object.freeze({ id: n.id, time: n.time, shape: validShape(n.shape), text: n.text, created_at: n.created_at, updated_at: n.updated_at,
    ...(n.sent_at === undefined ? {} : { sent_at: n.sent_at }) });
}

/** Bind notes to a visual of the open project. `size` is naturalWidth/Height or videoWidth/Height. */
export function bindVisual(projectId: Project["id"], visual: Visual, size: Size, commit: Decision["signoff_sha"] = null) {
  if (visual.project_id !== projectId) refuse("project", "This media belongs to another project.");
  return validTarget({
    project_id: visual.project_id, visual_id: visual.id, mime: visual.mime, created_at: visual.created_at, commit,
    width: size.width, height: size.height,
  });
}

/**
 * Compares a draft's revision with what is on screen. Pass the project's list from api.visualsList, or null
 * while it is loading or failed, which proves nothing about the media.
 * unavailable: deleted, or it doesn't load. stale: other properties, or shown for another commit.
 */
export function mediaState(
  target: MediaTarget, visuals: readonly Visual[] | null,
  now: { commit: Decision["signoff_sha"]; size?: Size; loadFailed?: boolean },
): "current" | "stale" | "unavailable" | "unknown" {
  if (now.loadFailed) return "unavailable";
  if (!visuals) return "unknown";
  const v = visuals.find(x => x.id === target.visual_id && x.project_id === target.project_id);
  if (!v) return "unavailable";
  return v.mime !== target.mime || v.created_at !== target.created_at || now.commit !== target.commit ||
    (now.size && (now.size.width !== target.width || now.size.height !== target.height)) ? "stale" : "current";
}

// ---- Storage: one localStorage entry per project, visual and commit.

const PREFIX = "council.annotations:";
const projectPrefix = (id: string) => `${PREFIX}${id}/`;
const keyOf = (t: MediaTarget) => `${projectPrefix(t.project_id)}${t.visual_id}/${t.commit ?? ""}`;

/** The notes before `step`, or null when the step can't have led to these notes. */
function before(notes: readonly Readonly<Note>[], step: UndoStep): Readonly<Note>[] | null {
  const { id, index, note } = step;
  const at = notes.findIndex(n => n.id === id);
  if (at < 0) return note && index <= notes.length && notes.length < LIMITS.notes ? [...notes.slice(0, index), note, ...notes.slice(index)] : null;
  if (at !== index) return null;
  if (!note) return notes.filter(n => n.id !== id);
  // An edit never moves a note to another frame.
  return note.time === notes[at].time && note.created_at === notes[at].created_at ? notes.map(n => n.id === id ? note : n) : null;
}

/** Null when the entry isn't a whole, valid draft for exactly this key. */
function parse(raw: string, key: string): Stored | null {
  try {
    const s = JSON.parse(raw);
    if (s.v !== 1 || !Array.isArray(s.notes) || !Array.isArray(s.undo) ||
        s.notes.length > LIMITS.notes || s.undo.length > LIMITS.undo) return null;
    const target = validTarget(s.target);
    if (keyOf(target) !== key) return null;
    const notes = (s.notes as Note[]).map(n => validNote(n, target.mime));
    if (new Set(notes.map(n => n.id)).size !== notes.length) return null;
    const undo = (s.undo as UndoStep[]).map(({ id, index, note }) => {
      if (!isId(id) || !Number.isInteger(index) || index < 0 || (note && note.id !== id)) refuse("invalid", "Damaged undo step");
      return { id, index, note: note && validNote(note, target.mime) };
    });
    // Walk the whole history back: every undo must lead to a draft that is valid too.
    let past: Readonly<Note>[] | null = notes;
    for (const step of [...undo].reverse()) if (!(past = before(past, step))) return null;
    return { target, notes, undo };
  } catch {
    return null;
  }
}

function draftKeys(prefix: string) {
  const keys: string[] = [];
  for (let i = 0; i < localStorage.length; i++) {
    const key = localStorage.key(i);
    if (key?.startsWith(prefix)) keys.push(key);
  }
  return keys;
}

function write(key: string, draft: Stored) {
  const others = draftKeys(PREFIX).reduce((sum, k) => k === key ? sum : sum + k.length + (localStorage.getItem(k)?.length ?? 0), 0);
  // Without room for the undo steps, still keep the notes.
  for (const undo of draft.undo.length ? [draft.undo, []] : [[]]) {
    const raw = JSON.stringify({ v: 1, ...draft, undo });
    if (others + key.length + raw.length > LIMITS.stored) continue;
    try {
      localStorage.setItem(key, raw);
      return raw;
    } catch { /* over the browser's own quota */ }
  }
  return null;
}

// ---- Drafts

/** One revision's notes. Follows Svelte's store contract, so `$draft` in a component is its DraftView. */
class AnnotationDraft {
  private notes: Readonly<Note>[] = [];
  private undoSteps: UndoStep[] = [];
  private target: Readonly<MediaTarget>;
  /** The stored text these notes started from. Anything else in storage isn't ours to replace. */
  private base: string | null = null;
  private dirty = false;
  private stale = false;
  private problem: Problem | null = null;
  private listeners = new Set<(view: DraftView) => void>();

  constructor(private readonly key: string, private asked: Readonly<MediaTarget>) {
    this.target = asked;
    this.load();
  }

  get summary(): DraftSummary { return summarize(this.target, this.notes, this.undoSteps, !this.dirty); }

  get view(): DraftView {
    return {
      target: this.target, notes: this.notes, canUndo: this.undoSteps.length > 0,
      saved: !this.dirty, problem: this.problem, stale: this.stale,
    };
  }

  /** Nothing would be lost by forgetting this object. */
  get idle() { return !this.dirty && !this.listeners.size && !this.notes.length && !this.undoSteps.length; }

  subscribe(run: (view: DraftView) => void) {
    // A wrapper, so subscribing the same function twice gives two subscriptions.
    const listener = (view: DraftView) => run(view);
    this.listeners.add(listener);
    listener(this.view);
    return () => { this.listeners.delete(listener); };
  }

  private notify() {
    const view = this.view;
    for (const run of [...this.listeners]) run(view);
  }

  private load() {
    let raw: string | null;
    try {
      raw = localStorage.getItem(this.key);
    } catch {
      this.problem = "unavailable";
      this.compare();
      return;
    }
    const stored = raw === null ? { target: this.asked, notes: [], undo: [] } : parse(raw, this.key);
    this.problem = stored ? null : "unreadable";
    if (!stored) return this.compare();
    this.base = raw;
    this.dirty = false;
    this.target = stored.target;
    this.notes = stored.notes;
    this.undoSteps = stored.undo;
    this.compare();
  }

  private compare() {
    // Nothing loaded and nothing written yet: there are no notes that belong to earlier properties.
    if (!this.dirty && this.base === null) this.target = this.asked;
    this.stale = (Object.keys(this.asked) as (keyof MediaTarget)[]).some(k => this.asked[k] !== this.target[k]);
  }

  /** Called when the draft is opened again: pick up another window's changes unless ours aren't saved yet. */
  reopen(asked: Readonly<MediaTarget>) {
    this.asked = asked;
    if (this.dirty) this.compare();
    else this.load();
    this.notify();
  }

  private save() {
    this.dirty = true;
    try {
      const now = localStorage.getItem(this.key);
      if (now !== this.base) this.problem = now === null || parse(now, this.key) ? "conflict" : "unreadable";
      else {
        const empty = !this.notes.length && !this.undoSteps.length;
        if (empty) localStorage.removeItem(this.key);
        const raw = empty ? null : write(this.key, { target: this.target, notes: this.notes, undo: this.undoSteps });
        this.problem = empty || raw !== null ? null : "full";
        if (!this.problem) {
          this.base = raw;
          this.dirty = false;
        }
      }
    } catch {
      this.problem = "unavailable";
    }
    this.notify();
  }

  private alive() {
    if (removedProjects.has(this.target.project_id)) refuse("removed", "This project was removed.");
  }

  private indexOf(id: string) {
    const index = this.notes.findIndex(n => n.id === id);
    return index < 0 ? refuse("missing", "That note is no longer in this draft.") : index;
  }

  private change(notes: Readonly<Note>[], step?: UndoStep) {
    // An unused draft may have been let go before this first edit.
    if (!drafts.has(this.key)) drafts.set(this.key, this);
    this.notes = notes;
    if (step) this.undoSteps = [...this.undoSteps, step].slice(-LIMITS.undo);
    this.save();
  }

  add(note: { time: number | null; shape: Shape; text?: string }): string {
    this.alive();
    if (this.stale) refuse("stale", "This media has changed since these notes were made.");
    if (this.notes.length >= LIMITS.notes) refuse("limit", `A draft can have at most ${LIMITS.notes} notes.`);
    const now = Date.now();
    // getRandomValues works on non-HTTPS Remote too.
    const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), n => n.toString(16).padStart(2, "0")).join("");
    const next = validNote({ id, time: note.time, shape: note.shape, text: note.text ?? "", created_at: now, updated_at: now }, this.target.mime);
    this.change([...this.notes, next], { id, index: this.notes.length, note: null });
    return id;
  }

  /**
   * Move or reword a note. It can't move to another frame. `merge` makes this part of the last undo step when
   * that step is about the same note, so one undo takes back a whole stretch of typing.
   */
  update(id: string, patch: { shape?: Shape; text?: string }, merge = false) {
    this.alive();
    const index = this.indexOf(id);
    const old = this.notes[index];
    const next = validNote({ ...old, shape: patch.shape ?? old.shape, text: patch.text ?? old.text, updated_at: Date.now(), sent_at: undefined }, this.target.mime);
    if (next.text === old.text && JSON.stringify(next.shape) === JSON.stringify(old.shape)) return;
    this.change(this.notes.map(n => n === old ? next : n), merge && this.undoSteps.at(-1)?.id === id ? undefined : { id, index, note: old });
  }

  /** The coordinator got these. One that was changed while it was on its way stays unsent. Not an undo step. */
  markSent(sent: readonly Pick<Note, "id" | "text" | "shape">[]) {
    this.alive();
    const now = Date.now();
    const same = (a: Pick<Note, "text" | "shape">, b: Pick<Note, "text" | "shape">) => a.text === b.text && JSON.stringify(a.shape) === JSON.stringify(b.shape);
    const notes = this.notes.map(n => sent.some(s => s.id === n.id && same(s, n)) ? Object.freeze({ ...n, sent_at: now }) : n);
    const marked = new Set(notes.filter((n, i) => n !== this.notes[i]).map(n => n.id));
    if (!marked.size) return;
    // What the coordinator got before is out of date now, so undo must not bring it back as sent.
    this.undoSteps = this.undoSteps.map(s => s.note?.sent_at !== undefined && marked.has(s.id) ? { ...s, note: Object.freeze({ ...s.note, sent_at: undefined }) } : s);
    this.change(notes);
  }

  /** Delete one note. Undo brings it back. */
  remove(id: string) {
    this.alive();
    const index = this.indexOf(id);
    this.change(this.notes.filter(n => n.id !== id), { id, index, note: this.notes[index] });
  }

  undo(): boolean {
    this.alive();
    const step = this.undoSteps.at(-1);
    if (!step) return false;
    const notes = before(this.notes, step);
    if (!notes) return false;
    this.undoSteps = this.undoSteps.slice(0, -1);
    this.change(notes);
    return true;
  }

  /** Try again to save what is only in memory, or to read what couldn't be read. True when nothing is wrong any more. */
  retry(): boolean {
    this.alive();
    if (this.dirty) this.save();
    else if (this.problem) {
      this.load();
      this.notify();
    }
    return !this.dirty && !this.problem;
  }

  /** The user's answer to a conflict or an unreadable draft: replace what is stored, or take it and drop mine. */
  resolve(keep: "mine" | "stored") {
    this.alive();
    if (this.problem !== "conflict" && this.problem !== "unreadable") return;
    let now: string | null;
    try {
      now = localStorage.getItem(this.key);
    } catch {
      return refuse("unavailable", "The saved notes can't be reached right now.");
    }
    if (keep === "mine") {
      this.base = now;
      this.save();
    } else {
      if (now !== null && !parse(now, this.key)) refuse("unreadable", "The saved notes can't be read.");
      this.load();
      this.notify();
    }
  }

  /** Delete the whole draft, undo steps included. There is no way back, so ask first. */
  discard() {
    this.alive();
    try {
      const now = localStorage.getItem(this.key);
      if (now !== this.base) {
        if (now !== null && !parse(now, this.key)) refuse("unreadable", "The saved notes can't be read.");
        refuse("conflict", "These notes were changed in another window.");
      }
      localStorage.removeItem(this.key);
    } catch (e) {
      if (e instanceof AnnotationError) throw e;
      refuse("unavailable", "The saved notes can't be reached right now.");
    }
    this.load();
    this.notify();
  }

  /** The project is gone: empty this object. alive() stops later edits. */
  forget() {
    this.notes = [];
    this.undoSteps = [];
    this.dirty = false;
    this.problem = null;
    this.notify();
  }
}
export type { AnnotationDraft };

// Open drafts of this window. A remounted view must find edits that couldn't be saved.
const drafts = new Map<string, AnnotationDraft>();
// IDs are never reused. A draft still held somewhere must not write a deleted project's notes back.
const removedProjects = new Set<string>();

/** The draft for one revision. Reads storage and writes nothing. */
export function openDraft(target: MediaTarget): AnnotationDraft {
  const asked = validTarget(target);
  if (removedProjects.has(asked.project_id)) refuse("removed", "This project was removed.");
  const key = keyOf(asked);
  for (const [k, d] of drafts) if (k !== key && d.idle) drafts.delete(k);
  let draft = drafts.get(key);
  if (draft) draft.reopen(asked);
  else drafts.set(key, draft = new AnnotationDraft(key, asked));
  return draft;
}

export interface DraftSummary {
  target: Readonly<MediaTarget>;
  /** Can be 0: the notes were deleted, but the deletion isn't saved yet or can still be undone. */
  notes: number;
  /** How many of them the coordinator hasn't got. */
  unsent: number;
  canUndo: boolean;
  /** The last change to any note in it, deleted ones included. 0 when there is none. */
  updated_at: number;
  saved: boolean;
}

function summarize(target: Readonly<MediaTarget>, notes: readonly Readonly<Note>[], undo: readonly UndoStep[], saved: boolean): DraftSummary {
  const times = [...notes, ...undo.flatMap(s => s.note ?? [])].map(n => n.updated_at);
  return { target, notes: notes.length, unsent: notes.filter(n => n.sent_at === undefined).length, canUndo: undo.length > 0, updated_at: Math.max(0, ...times), saved };
}

/**
 * Everything one project has stored or not saved yet, newest first, including drafts whose media is gone.
 * `unreadable` holds the storage keys of damaged drafts, for discardUnreadable.
 */
export function listDrafts(projectId: Project["id"]): { drafts: DraftSummary[]; unreadable: string[]; available: boolean } {
  const found = new Map<string, DraftSummary>();
  const unreadable: string[] = [];
  let available = true;
  try {
    for (const key of draftKeys(projectPrefix(projectId))) {
      const raw = localStorage.getItem(key);
      const stored = raw === null ? null : parse(raw, key);
      if (stored) found.set(key, summarize(stored.target, stored.notes, stored.undo, true));
      else if (raw !== null) unreadable.push(key);
    }
  } catch {
    available = false;
  }
  // Edits that aren't saved are newer than what storage says.
  for (const [key, draft] of drafts) {
    const summary = draft.summary;
    if (summary.target.project_id === projectId && !summary.saved) found.set(key, summary);
  }
  return { drafts: [...found.values()].sort((a, b) => b.updated_at - a.updated_at), unreadable, available };
}

/** Delete one damaged draft for good, also when its media is gone. Ask first. */
export function discardUnreadable(projectId: Project["id"], key: string) {
  if (!key.startsWith(projectPrefix(projectId))) refuse("project", "These notes belong to another project.");
  try {
    const raw = localStorage.getItem(key);
    if (raw === null) return;
    if (parse(raw, key)) refuse("conflict", "These notes can be read again. Open them instead.");
    localStorage.removeItem(key);
  } catch (e) {
    if (e instanceof AnnotationError) throw e;
    refuse("unavailable", "The saved notes can't be reached right now.");
  }
}

// Only deleting the project deletes its notes. A null removal means this browser was unpaired: what the
// user wrote stays for when they pair it again.
onForget(removal => {
  if (removal?.kind !== "project") return;
  removedProjects.add(removal.id);
  const prefix = projectPrefix(removal.id);
  for (const [key, draft] of drafts) {
    if (!key.startsWith(prefix)) continue;
    draft.forget();
    drafts.delete(key);
  }
  try {
    for (const key of draftKeys(prefix)) localStorage.removeItem(key);
  } catch { /* storage unavailable */ }
});
