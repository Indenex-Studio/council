// Navigation continuity for the redesign (#131): where a reader was in a conversation, what had
// keyboard focus, and where to go back to. Holds IDs, pixel offsets and carets only. Message text
// stays with Timeline and historyCache, unsent text with projectDraft, draftFor and groupDraft.
// How the shell and the chat use this: README.md in this folder.
import { tick } from "svelte";
import { follow, locate, type ReadingPosition } from "../../follow";
import { onForget, onMove, type Kind } from "../../historyCache";
import type { View } from "../../state.svelte";

/** One conversation. An ID that turns up under another project is another conversation. */
export type Place = { readonly kind: Kind; readonly id: string; readonly projectId: string | null };
export const projectPlace = (id: string): Place => ({ kind: "project", id, projectId: id });
export const threadPlace = (id: string, projectId: string): Place => ({ kind: "thread", id, projectId });
export const chatPlace = (id: string, projectId: string | null): Place => ({ kind: "chat", id, projectId });

/** The conversation a view shows, if any. `askChat` is the chat open in Ask. */
export function placeOf(view: View, askChat: { id: string; project_id?: string | null } | null = null): Place | null {
  if (view.kind === "thread") return threadPlace(view.id, view.projectId);
  if (view.kind === "ask") return askChat && chatPlace(askChat.id, askChat.project_id ?? null);
  if (view.kind !== "project") return null;
  if (view.section === "chat") return projectPlace(view.id);
  return view.section === "group" && view.chat ? chatPlace(view.chat, view.id) : null;
}
/** The view that shows a conversation. An Ask chat also needs `chat.open(place.id)`. */
export function viewOf(place: Place): View {
  if (place.kind === "project") return { kind: "project", id: place.id, section: "chat" };
  if (place.projectId === null) return { kind: "ask" };
  if (place.kind === "thread") return { kind: "thread", id: place.id, projectId: place.projectId };
  return { kind: "project", id: place.projectId, section: "group", chat: place.id };
}

/** How many conversations are remembered, and how many rows on each side of a reading position. */
export const MAX_PLACES = 64;
export const NEIGHBOURS = 8;

type Reading = ReadingPosition & { after: string[]; before: string[] };
type Memory = {
  place: Place;
  seen: number;
  reading?: Reading;
  jump?: string;
  focus?: { name: string; caret?: Parameters<HTMLTextAreaElement["setSelectionRange"]> };
};
const memories = new Map<string, Memory>();
// The newest visit to a conversation owns it. Anything a former visit still has in flight is ignored.
const owners = new Map<string, Visit>();
let visits = 0;
const keyOf = (place: Place) => place.kind + ":" + place.id;

function memoryOf(place: Place): Memory {
  const key = keyOf(place);
  let memory = memories.get(key);
  if (memory?.place.projectId !== place.projectId) memory = undefined;
  memory ??= { place, seen: 0 };
  // Reinserting keeps the map in order of use.
  memories.delete(key);
  memories.set(key, memory);
  if (memories.size > MAX_PLACES) memories.delete(memories.keys().next().value!);
  return memory;
}

onForget(removal => {
  const gone = ({ kind, id, projectId }: Place) => !removal || (kind === removal.kind && id === removal.id) ||
    (removal.kind === "project" && (projectId === removal.id || (kind === "thread" && !!removal.threads?.includes(id))));
  for (const [key, memory] of memories) if (gone(memory.place)) memories.delete(key);
  for (const [key, visit] of owners) if (gone(visit.place)) owners.delete(key);
});
onMove((id, projectId) => {
  const key = keyOf({ kind: "chat", id, projectId });
  // null is a place of its own: outside any project.
  const left = (at?: { place: Place }) => !!at && at.place.projectId !== projectId;
  if (left(memories.get(key))) memories.delete(key);
  if (left(owners.get(key))) owners.delete(key);
});

/** Call when a conversation mounts, and `leave()` when it unmounts. Reads and writes nothing else. */
export function enter(place: Place): Visit {
  // The new copy can mount before the old one unmounts.
  owners.get(keyOf(place))?.handOver();
  const visit = new Visit(place);
  memoryOf(place).seen = ++visits;
  owners.set(keyOf(place), visit);
  return visit;
}

/** Open this message the next time the conversation is shown, and in no other conversation. */
export function jumpTo(place: Place, item: string) {
  memoryOf(place).jump = item;
}

/** The conversation last open in a project (null: outside projects), to return to from another view.
 * `exists` skips those the caller knows are gone, such as a chat that moved while Remote was offline. */
export function lastIn(projectId: string | null, kinds: readonly Kind[] = ["project", "thread", "chat"],
  exists: (place: Place) => boolean = () => true): Place | undefined {
  let last: Memory | undefined;
  for (const memory of memories.values()) {
    const { place, seen } = memory;
    if (seen > (last?.seen ?? 0) && place.projectId === projectId && kinds.includes(place.kind) && exists(place)) last = memory;
  }
  return last?.place;
}

export type History = "loading" | "older" | "complete";
/** What is loaded of a conversation. A preview stays "loading" until it is verified, also when a try failed:
 * offline, a missing row says nothing about whether it still exists. */
export function historyOf(loading: boolean, verified: boolean, hasOlder: boolean | undefined): History {
  return loading || !verified ? "loading" : hasOlder ? "older" : "complete";
}

export type Conversation = {
  scroller: HTMLElement;
  /** Selector of the user's own messages, as for `follow`. */
  mine: string;
  refresh(atBottom: boolean, hasMine: boolean): void;
  /** Use `historyOf`. */
  history(): History;
  /** Load everything older. Asked for at most once, only when `history()` is "older" and the row isn't loaded. */
  loadOlder(): void;
};
export type Following = {
  /** Call after each render of the history, and when loading ends or fails. */
  settle(): void;
  stop(): void;
};

const rowOf = (s: HTMLElement, id: string) => s.querySelector<HTMLElement>(`[data-item="${CSS.escape(id)}"]`);

// Rows next to a reading position, nearest first, in case its own row is deleted.
function around(s: HTMLElement, id: string): Pick<Reading, "after" | "before"> {
  const walk = (step: "nextElementSibling" | "previousElementSibling") => {
    const found: string[] = [];
    let from: Element | null | undefined = rowOf(s, id);
    while (from && from !== s && found.length < NEIGHBOURS) {
      for (let el = from[step]; el && found.length < NEIGHBOURS; el = el[step]) {
        const row = el.matches("[data-item]") ? el : el.querySelector("[data-item]");
        if (row instanceof HTMLElement && row.dataset.item) found.push(row.dataset.item);
      }
      // Ask lays its replies side by side inside one row.
      from = from.parentElement;
    }
    return found;
  };
  return { after: walk("nextElementSibling"), before: walk("previousElementSibling") };
}

// The remembered row, else the nearest one that is left, else nothing: the latest message.
function survivor(s: HTMLElement, reading?: Reading): ReadingPosition | undefined {
  if (!reading) return;
  const { id, offset, live } = reading;
  if (live) {
    // The reply is still there when only the message before it is gone.
    const base = [id, ...reading.before].find(x => rowOf(s, x));
    const at = base && { id: base, offset: 0, live };
    if (at && locate(s, at)!.row !== rowOf(s, base)) return at;
  }
  if (rowOf(s, id)) return { id, offset };
  const next = reading.after.find(id => rowOf(s, id));
  // The next row moves up into the gap. It was never scrolled past, so never hide its start.
  if (next) return { id: next, offset: Math.max(0, offset) };
  const previous = reading.before.find(id => rowOf(s, id));
  return previous ? { id: previous, offset: 0 } : undefined;
}

const NAMED = "[data-keep-focus]";
const usable = (el: HTMLElement | null | undefined): el is HTMLElement =>
  !!el?.isConnected && !el.matches(":disabled") && !el.closest("[inert], [hidden]") && el.checkVisibility?.() !== false;
function focusLost() {
  const active = document.activeElement;
  return !active || active === document.body || active === document.documentElement;
}

export class Visit {
  private restored = false;
  private held = new Set<() => void>();
  constructor(readonly place: Place) {}

  /** False once left, re-entered elsewhere, or deleted. Check it before a late reply navigates or scrolls. */
  get current() {
    return owners.get(keyOf(this.place)) === this;
  }
  /** Wrap a callback so that it does nothing after this visit. */
  guard<A extends unknown[]>(run: (...args: A) => void) {
    return (...args: A) => { if (this.current) run(...args); };
  }
  /** The message this visit opens at, for a row that has to be unfolded first. Read it before `follow`. */
  get opensAt(): string | undefined {
    const memory = this.current ? memories.get(keyOf(this.place)) : undefined;
    return memory?.jump ?? memory?.reading?.id;
  }
  leave() {
    this.handOver();
    if (this.current) owners.delete(keyOf(this.place));
  }
  /** Save what is only known now, for the next visit. `enter` and `leave` do this. */
  handOver() {
    if (this.current) for (const save of this.held) save();
  }

  /** Restore the reading position, or open at the latest and follow it. Wraps `follow`: use one or the other. */
  follow(c: Conversation): Following {
    const { scroller } = c;
    const memory = this.current ? memoryOf(this.place) : undefined;
    const jump = memory?.jump;
    if (memory) delete memory.jump;
    // Where to go. Kept until the reader does something else, or it was reached in verified history:
    // a cached preview can lack rows, so that it is missing or can't be scrolled to its offset yet.
    let target: Reading | { jump: string } | undefined = jump ? { jump } : memory?.reading;
    let landed = false;
    // Showing the nearest row instead, because loading the older ones failed. The target still counts.
    let instead = false;
    let waiting = false;
    let asking = false;
    let asked = false;
    let stopped = false;

    const top = (el: HTMLElement) => el.getBoundingClientRect().top - scroller.getBoundingClientRect().top;
    const find = () => {
      if (!target) return;
      if (!("jump" in target)) return locate(scroller, target);
      const row = rowOf(scroller, target.jump);
      return row ? { row, offset: (scroller.clientHeight - row.offsetHeight) / 2 } : undefined;
    };
    const record = (position?: ReadingPosition) => {
      if (!stopped && this.current) memoryOf(this.place).reading = position && { ...position, ...around(scroller, position.id) };
    };
    const start = (saved: ReadingPosition | undefined, focus: string | null) => {
      landed = waiting = false;
      return follow(scroller, c.mine, focus, report, {
        saved,
        save: (position, moved = true) => {
          if (moved) target = undefined;
          if (!target) record(position);
        },
        reveal: () => {
          if (stopped || !this.current) return;
          const history = c.history();
          waiting = history === "loading";
          if (history !== "older" || asked) return;
          asked = asking = true;
          try { c.loadOlder(); } finally { asking = false; }
        },
      });
    };
    const restart = (saved?: ReadingPosition, focus: string | null = null) => {
      stop();
      stop = start(saved, focus);
    };
    // Reached before the history was verified: go to the exact place once it is.
    const confirm = (at: { row: HTMLElement; offset: number }) => {
      if (c.history() === "loading") return;
      const position = target && ("jump" in target ? { id: target.jump, offset: at.offset } : target);
      if (target && "jump" in target) record(position);
      target = undefined;
      if (Math.abs(top(at.row) - at.offset) > 1) restart(position);
    };
    // follow reports last in each layout, so by then it has moved to the row if that is there.
    const report = (bottom: boolean, any: boolean) => {
      if (stopped || !this.current) return;
      const at = instead ? undefined : find();
      if (at && landed) confirm(at);
      else if (at && target) {
        const offset = top(at.row);
        if (!("jump" in target)) landed = true;
        else if (offset < scroller.clientHeight && offset + at.row.offsetHeight > 0) {
          landed = true;
          record({ id: target.jump, offset });
        }
        if (landed && c.history() !== "loading") target = undefined;
      }
      c.refresh(bottom, any);
    };
    let stop = start(jump ? undefined : memory?.reading, jump ?? null);

    // follow gives up its target on these too. Loading older rows for the target also unpins.
    const events = new AbortController();
    const options = { signal: events.signal, passive: true };
    const cancel = () => { if (!asking) target = undefined; };
    scroller.addEventListener("unpin", cancel, options);
    scroller.addEventListener("touchmove", cancel, options);
    scroller.addEventListener("wheel", e => { if (e.deltaY < 0) cancel(); }, options);

    // A remount before the message was found, such as on a reconnect, still has to open it.
    const keepJump = () => { if (target && "jump" in target) memoryOf(this.place).jump ??= target.jump; };
    this.held.add(keepJump);

    return {
      settle: () => {
        if (stopped || !this.current || !target) return;
        const again = () => target && restart("jump" in target ? undefined : target, "jump" in target ? target.jump : null);
        const at = find();
        if (at && instead) {
          instead = false;
          again();
          return;
        }
        if (at) {
          // Otherwise follow goes there at its next layout.
          if (landed) confirm(at);
          return;
        }
        const history = c.history();
        if (history === "loading") return;
        if (history === "older" && !asked) {
          // follow asks once, at a layout. If that was too early, start over so that it asks now.
          if (waiting || landed) again();
          return;
        }
        if (instead && history === "older") return;
        // Failed to load, or gone.
        instead = history === "older";
        if (!instead) target = undefined;
        restart(survivor(scroller, memories.get(keyOf(this.place))?.reading));
      },
      stop: () => {
        if (this.current) keepJump();
        this.held.delete(keepJump);
        target = undefined;
        stopped = true;
        events.abort();
        stop();
      },
    };
  }

  /** Remember which `data-keep-focus="name"` control inside `root` had focus last. Returns a stop function. */
  trackFocus(root: HTMLElement): () => void {
    const events = new AbortController();
    const options = { signal: events.signal, passive: true };
    // The caret moves without any focus event, and a remount removes the control without a blur.
    // So also read it when the visit ends. A removed text box still knows its selection.
    let focused: HTMLElement | null = null;
    const save = () => {
      const el = focused;
      if (!el || !this.current) return;
      const caret: NonNullable<Memory["focus"]>["caret"] = el instanceof HTMLTextAreaElement ? [el.selectionStart, el.selectionEnd, el.selectionDirection] : undefined;
      memoryOf(this.place).focus = { name: el.dataset.keepFocus!, caret };
    };
    root.addEventListener("focusin", e => {
      focused = e.target instanceof Element ? e.target.closest<HTMLElement>(NAMED) : null;
      save();
    }, options);
    root.addEventListener("focusout", () => {
      save();
      focused = null;
    }, options);
    this.held.add(save);
    // Whatever the user does first wins over a late restore.
    const settled = () => { this.restored = true; };
    document.addEventListener("focusin", settled, options);
    document.addEventListener("pointerdown", settled, options);
    return () => {
      save();
      this.held.delete(save);
      events.abort();
    };
  }

  /** Give the remembered control its focus back, once per visit, and only if nothing else has focus. */
  restoreFocus(root: HTMLElement): boolean {
    const focus = this.current && !this.restored ? memories.get(keyOf(this.place))?.focus : undefined;
    if (!focus || !focusLost()) return false;
    const el = [...root.querySelectorAll<HTMLElement>(NAMED)].find(x => x.dataset.keepFocus === focus.name);
    if (!usable(el)) return false;
    this.restored = true;
    el.focus({ preventScroll: true });
    if (focus.caret && el instanceof HTMLTextAreaElement) el.setSelectionRange(...focus.caret);
    return true;
  }
}

/** Focus for one rail or overlay: closing it returns focus to what opened it. */
export class RailFocus {
  private opener?: HTMLElement;
  private turn = 0;

  /** Call before showing the rail. */
  opening(opener: Element | null = document.activeElement) {
    this.turn++;
    this.opener = opener instanceof HTMLElement && opener !== document.body ? opener : undefined;
  }

  /** `hide` closes the rail. Focus moves only if it was inside `region` and closing left it nowhere. */
  async close(region: HTMLElement | null | undefined, hide: () => void, fallback?: () => HTMLElement | null | undefined): Promise<boolean> {
    const turn = ++this.turn;
    const inside = !!region?.contains(document.activeElement);
    const opener = this.opener;
    this.opener = undefined;
    hide();
    await tick();
    if (!inside || turn !== this.turn) return false;
    // A rail hidden by CSS alone can keep the focus inside it.
    if (!focusLost() && !region?.contains(document.activeElement)) return false;
    // The button that opened a rail is often replaced while the rail is open.
    const target = [opener, fallback?.()].find(usable);
    target?.focus({ preventScroll: true });
    return !!target;
  }
}
