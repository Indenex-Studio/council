// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { chatIn, forgetHistory, historyCache, type Removal } from "../../historyCache";
import { api, type ProjectChat, type ThreadEvent } from "../../api.svelte";
import { projectDraft } from "../../projectDrafts.svelte";
import { draftFor, observeThreads, Timeline } from "../../timeline.svelte";
import { chat as chats } from "../../chat.svelte";
import { associationRead } from "../../groupLists";
import { projects } from "../../projects.svelte";
import { chatPlace, enter, historyOf, jumpTo, lastIn, MAX_PLACES, placeOf, projectPlace, RailFocus, threadPlace, viewOf,
  type Conversation, type Following, type Place, type Visit } from "./index";

const events = vi.hoisted(() => new Map<string, Set<(e: unknown) => void>>());
vi.mock("../../api.svelte", async original => ({
  ...await original<typeof import("../../api.svelte")>(),
  onEvent: async (name: string, cb: (e: unknown) => void) => {
    if (!events.has(name)) events.set(name, new Set());
    events.get(name)!.add(cb);
    return () => events.get(name)!.delete(cb);
  },
}));
const emit = (name: string, e: unknown = {}) => { for (const cb of [...events.get(name) ?? []]) cb(e); };

// jsdom has no layout. Rows are stacked by the heights given here in a 100px viewport.
const observers = new Set<() => void>();
const HEIGHT = 100;
type Row = { id?: string; h: number; live?: string; seat?: string };
class Pane {
  el = document.createElement("div");
  private y = 0;
  constructor() {
    const el = this.el;
    const heights = () => [...el.children].map(c => Number((c as HTMLElement).dataset.h));
    const total = () => heights().reduce((a, b) => a + b, 0);
    const max = () => Math.max(0, total() - HEIGHT);
    Object.defineProperties(el, {
      clientHeight: { get: () => HEIGHT },
      scrollHeight: { get: () => Math.max(HEIGHT, total()) },
      scrollTop: { get: () => (this.y = Math.min(this.y, max())), set: (y: number) => { this.y = Math.max(0, Math.min(max(), y)); } },
    });
    el.getBoundingClientRect = () => new DOMRect(0, 0, 100, HEIGHT);
    document.body.append(el);
  }
  // Keyed like {#each}: a row that stays keeps its element.
  render(rows: Row[]) {
    const key = (r: Row) => r.id ?? (r.live ? "live:" + r.live : "plain");
    const old = new Map([...this.el.children].map(c => [(c as HTMLElement).dataset.key, c as HTMLElement]));
    const next = rows.map(r => {
      const row = old.get(key(r)) ?? document.createElement("div");
      row.dataset.key = key(r);
      row.dataset.h = String(r.h);
      if (r.id) row.dataset.item = r.id;
      if (r.live) { row.className = "live"; row.dataset.seat = r.live; }
      if (r.seat) row.dataset.seat = r.seat;
      Object.defineProperty(row, "offsetHeight", { configurable: true, get: () => Number(row.dataset.h) });
      row.getBoundingClientRect = () => {
        let top = -this.el.scrollTop;
        for (let el = row.previousElementSibling; el; el = el.previousElementSibling) top += Number((el as HTMLElement).dataset.h);
        return new DOMRect(0, top, 100, Number(row.dataset.h));
      };
      return row;
    });
    for (const c of [...this.el.children]) if (!next.includes(c as HTMLElement)) c.remove();
    next.forEach((row, i) => { if (this.el.children[i] !== row) this.el.insertBefore(row, this.el.children[i] ?? null); });
  }
  top(id: string) { return this.el.querySelector(`[data-item="${id}"]`)!.getBoundingClientRect().top || 0; }
  scrollTo(y: number) {
    this.el.scrollTop = y;
    this.el.dispatchEvent(new Event("scroll"));
  }
  get atBottom() { return this.el.scrollTop === this.el.scrollHeight - HEIGHT; }
}
async function layout() {
  await new Promise(done => setTimeout(done));
  for (const run of [...observers]) run();
}

const rows = (...ids: string[]): Row[] => ids.map(id => ({ id, h: 80 }));
const range = (from: number, to: number) => rows(...Array.from({ length: to - from }, (_, i) => "m" + (from + i)));

// What the chat component does with one mount.
function open(place: Place, content: Row[], over: Partial<Conversation> = {}) {
  const pane = new Pane();
  const visit = enter(place);
  pane.render(content);
  const following = visit.follow({ scroller: pane.el, mine: ".user", refresh() {}, history: () => "complete", loadOlder() {}, ...over });
  const close = () => { following.stop(); visit.leave(); pane.el.remove(); };
  closers.push(close);
  return { pane, visit, following, close };
}
const closers: (() => void)[] = [];

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    constructor(private cb: () => void) { observers.add(cb); }
    observe() {} unobserve() {}
    disconnect() { observers.delete(this.cb); }
  });
});
afterEach(() => {
  for (const close of closers.splice(0)) close();
  forgetHistory(null);
  document.body.replaceChildren();
  vi.restoreAllMocks();
});

const A = projectPlace("A");
const B = projectPlace("B");

describe("reading position", () => {
  it("opens a new conversation at the latest and follows it", async () => {
    const { pane } = open(A, range(0, 10));
    await layout();
    expect(pane.atBottom).toBe(true);
    pane.render(range(0, 11));
    await layout();
    expect(pane.atBottom).toBe(true);
  });

  it("restores each project's own row and offset through repeated rapid switches", async () => {
    let a = open(A, range(0, 10));
    await layout();
    a.pane.scrollTo(250);
    a.close();
    let b = open(B, range(0, 10));
    await layout();
    b.pane.scrollTo(90);
    b.close();
    for (let i = 0; i < 20; i++) {
      // A visit that closes before it was ever laid out must not lose the place.
      open(A, range(0, 10)).close();
      open(B, range(0, 10)).close();
    }
    a = open(A, range(0, 12));
    await layout();
    expect(a.pane.top("m3")).toBe(-10);
    a.close();
    b = open(B, range(0, 12));
    await layout();
    expect(b.pane.top("m1")).toBe(-10);
  });

  it("keeps the row when older messages load above it", async () => {
    const first = open(A, range(5, 15));
    await layout();
    first.pane.scrollTo(250);
    first.close();
    const back = open(A, range(0, 15));
    await layout();
    expect(back.pane.top("m8")).toBe(-10);
  });

  it("follows the latest again after the reader returned to the bottom", async () => {
    const first = open(A, range(0, 10));
    await layout();
    first.pane.scrollTo(100);
    first.pane.scrollTo(10_000);
    first.close();
    const back = open(A, range(0, 14));
    await layout();
    expect(back.pane.atBottom).toBe(true);
  });

  it("keeps its place when a rail toggle changes the column width", async () => {
    const { pane } = open(A, range(0, 10));
    await layout();
    pane.scrollTo(250);
    for (const h of [120, 80, 120]) {
      pane.render(range(0, 10).map(r => ({ ...r, h })));
      await layout();
      expect(pane.top("m3")).toBe(-10);
    }
  });

  it("saves a place in a tool run or an unfinished reply by the nearest message", async () => {
    const content = [...range(0, 3), { h: 300 }, { id: "after", h: 80 }, ...range(3, 6)];
    const near = open(A, content);
    await layout();
    near.pane.scrollTo(500);
    near.close();
    const back = open(A, content);
    await layout();
    expect(back.pane.top("after")).toBe(40);
    back.close();

    const live = open(B, [...range(0, 3), { live: "seat", h: 400 }]);
    await layout();
    live.pane.scrollTo(350);
    live.close();
    // It finished while the reader was away.
    const done = open(B, [...range(0, 3), { id: "final", seat: "seat", h: 400 }, ...range(3, 8)]);
    await layout();
    expect(done.pane.top("final")).toBe(-110);
  });

  it("loads older rows once to find the place", async () => {
    const first = open(A, range(0, 20));
    await layout();
    first.pane.scrollTo(170);
    first.close();
    let history: "older" | "loading" | "complete" = "older";
    const loadOlder = vi.fn(() => { history = "loading"; back.pane.el.dispatchEvent(new Event("unpin")); });
    const back = open(A, range(10, 20), { history: () => history, loadOlder });
    back.following.settle();
    await layout();
    back.following.settle();
    await layout();
    expect(loadOlder).toHaveBeenCalledTimes(1);
    history = "complete";
    back.pane.render(range(0, 20));
    back.following.settle();
    await layout();
    expect(back.pane.top("m2")).toBe(-10);
    expect(loadOlder).toHaveBeenCalledTimes(1);
  });

  it("falls back to the loaded rows when older ones can't be loaded, without asking again", async () => {
    const first = open(A, range(0, 20));
    await layout();
    first.pane.scrollTo(170);
    first.close();
    let history: "older" | "loading" = "older";
    const loadOlder = vi.fn(() => { history = "loading"; });
    const back = open(A, range(10, 20), { history: () => history, loadOlder });
    await layout();
    history = "older";
    back.following.settle();
    await layout();
    back.following.settle();
    await layout();
    expect(loadOlder).toHaveBeenCalledTimes(1);
    // m10 is the nearest row after m2 that is loaded.
    expect(back.pane.top("m10")).toBe(0);
    back.close();
    // The place itself isn't given up.
    const later = open(A, range(0, 20));
    await layout();
    expect(later.pane.top("m2")).toBe(-10);
  });

  it.each([
    ["the row after it", ["m3"], "m4", 0],
    ["the next one left", ["m3", "m4", "m5"], "m6", 0],
  ])("moves to %s when the remembered row was deleted", async (_, deleted, id, top) => {
    const first = open(A, range(0, 20));
    await layout();
    first.pane.scrollTo(250);
    first.close();
    const back = open(A, range(0, 20).filter(r => !deleted.includes(r.id!)));
    back.following.settle();
    await layout();
    expect(back.pane.top(id)).toBe(top);
    // And it reads on from there instead of waiting for the deleted row.
    back.pane.scrollTo(back.pane.el.scrollTop + 80);
    back.close();
    const again = open(A, range(0, 20));
    await layout();
    expect(again.pane.el.scrollTop).toBeGreaterThan(250);
  });

  it("uses an earlier row, then the latest, when nothing after the place is left", async () => {
    const first = open(A, range(0, 20));
    await layout();
    first.pane.scrollTo(1050);
    first.close();
    // Still loading: not a deletion yet.
    let history: "loading" | "complete" = "loading";
    const back = open(A, [...rows("m10"), { h: 500 }], { history: () => history });
    back.following.settle();
    await layout();
    history = "complete";
    back.following.settle();
    await layout();
    expect(back.pane.top("m10")).toBe(0);
    back.close();
    const none = open(A, rows("x", "y", "z"));
    none.following.settle();
    await layout();
    expect(none.pane.atBottom).toBe(true);
    none.pane.render(rows("x", "y", "z", "w"));
    await layout();
    expect(none.pane.atBottom).toBe(true);
  });

  it("lets the reader's own scroll win over a place that is still loading", async () => {
    const first = open(A, range(0, 20));
    await layout();
    first.pane.scrollTo(170);
    first.close();
    let history: "loading" | "complete" = "loading";
    const back = open(A, range(10, 20), { history: () => history });
    await layout();
    back.pane.scrollTo(250);
    history = "complete";
    back.pane.render(range(9, 20));
    back.following.settle();
    await layout();
    expect(back.pane.top("m13")).toBe(-10);
  });
});

describe("a cached preview that isn't verified yet", () => {
  async function left(place: Place, y: number) {
    const first = open(place, range(0, 20));
    await layout();
    first.pane.scrollTo(y);
    first.close();
  }

  it("keeps the target while loading, then asks for older rows once", async () => {
    await left(A, 170);
    let history: "loading" | "older" | "complete" = "loading";
    const loadOlder = vi.fn(() => { history = "loading"; });
    const back = open(A, range(10, 20), { history: () => history, loadOlder });
    for (let i = 0; i < 3; i++) {
      back.following.settle();
      await layout();
    }
    expect(loadOlder).not.toHaveBeenCalled();
    history = "older";
    back.following.settle();
    await layout();
    expect(loadOlder).toHaveBeenCalledTimes(1);
    history = "complete";
    back.pane.render(range(0, 20));
    back.following.settle();
    await layout();
    expect(back.pane.top("m2")).toBe(-10);
    expect(loadOlder).toHaveBeenCalledTimes(1);
  });

  it.each(["settle", "layout"])("goes to the exact place once the rows after it arrive (%s first)", async order => {
    await left(A, 1050);
    let history: "loading" | "complete" = "loading";
    // Too short to scroll m13 to where it was.
    const back = open(A, range(0, 14), { history: () => history });
    await layout();
    expect(back.pane.top("m13")).toBe(20);
    history = "complete";
    back.pane.render(range(0, 20));
    if (order === "settle") back.following.settle();
    await layout();
    back.following.settle();
    await layout();
    expect(back.pane.top("m13")).toBe(-10);
  });

  it("asks again when the preview had the row but the verified page doesn't", async () => {
    await left(A, 170);
    let history: "loading" | "older" | "complete" = "loading";
    const loadOlder = vi.fn(() => { history = "loading"; });
    const back = open(A, range(0, 20), { history: () => history, loadOlder });
    await layout();
    history = "older";
    back.pane.render(range(10, 20));
    back.following.settle();
    await layout();
    expect(loadOlder).toHaveBeenCalledTimes(1);
    history = "complete";
    back.pane.render(range(0, 20));
    back.following.settle();
    await layout();
    expect(back.pane.top("m2")).toBe(-10);
  });

  it("does the same for a message to jump to, and centres it", async () => {
    let history: "loading" | "older" | "complete" = "loading";
    const loadOlder = vi.fn(() => { history = "loading"; });
    jumpTo(A, "m2");
    const back = open(A, range(10, 20), { history: () => history, loadOlder });
    back.following.settle();
    await layout();
    history = "older";
    back.following.settle();
    await layout();
    history = "complete";
    back.pane.render(range(0, 20));
    back.following.settle();
    await layout();
    expect(loadOlder).toHaveBeenCalledTimes(1);
    expect(back.pane.top("m2")).toBe(10);
  });

  it("leaves the reader alone who scrolled before it was verified", async () => {
    await left(A, 170);
    let history: "loading" | "complete" = "loading";
    const back = open(A, range(0, 20), { history: () => history });
    await layout();
    back.pane.scrollTo(570);
    history = "complete";
    back.following.settle();
    await layout();
    expect(back.pane.top("m7")).toBe(-10);
  });
});

describe("two replies written at once", () => {
  const live = (seat: string, h: number): Row => ({ live: seat, h });
  const done = (id: string, seat: string, h: number): Row => ({ id, seat, h });
  // 110px into the reviewer's reply, below the coordinator's.
  async function left() {
    const first = open(A, [...range(0, 3), live("c", 200), live("r", 400)]);
    await layout();
    first.pane.scrollTo(550);
    first.close();
  }
  const seatTop = (pane: Pane, seat: string) => pane.el.querySelector(`[data-seat=${seat}]`)!.getBoundingClientRect().top;

  it.each<[string, Row[]]>([
    ["both grew", [live("c", 500), live("r", 700)]],
    ["the one above finished longer", [done("c1", "c", 600), live("r", 500)]],
    ["the one being read finished", [done("r1", "r", 450), live("c", 900)]],
    ["both finished and the next turn started", [done("c1", "c", 300), done("r1", "r", 450), { id: "u", h: 80 }, live("c", 90), live("r", 300)]],
  ])("keeps the place inside the one being read after %s", async (_, after) => {
    await left();
    const back = open(A, [...range(0, 3), ...after]);
    await layout();
    expect(seatTop(back.pane, "r")).toBe(-110);
    // And it holds while they keep growing on screen.
    back.pane.render([...range(0, 3), ...after.map(r => r.live === "c" ? { ...r, h: r.h + 300 } : r)]);
    await layout();
    expect(seatTop(back.pane, "r")).toBe(-110);
  });

  it("finds the reply when the message before it was deleted", async () => {
    await left();
    const back = open(A, [...range(0, 2), live("c", 500), live("r", 700)]);
    back.following.settle();
    await layout();
    expect(seatTop(back.pane, "r")).toBe(-110);
  });
});

describe("a reply with a known message ID", () => {
  const say = (message_id: string) => emit("thread-event", { kind: "delta", thread_id: "c", project_id: "A", generation: 1, message_id, text: "x" });
  const reply = (id: string): Row => ({ id, seat: "c", h: 400 });
  const live: Row = { live: "c", h: 400 };
  const topOf = (pane: Pane, id: string) => id === "live" ? pane.el.querySelector(".live")!.getBoundingClientRect().top : pane.top(id);
  let stop: () => void;
  beforeEach(() => { stop = observeThreads(() => {}); say("second"); });
  afterEach(() => stop());

  // 110px into the second reply, before the first one has been saved.
  async function reading() {
    const o = open(A, [...range(0, 3), live]);
    await layout();
    o.pane.scrollTo(350);
    return o;
  }

  it.each<[string, Row[], string, string?]>([
    ["is still written", [reply("first"), live], "live"],
    ["finished too", [reply("first"), reply("second")], "second"],
    ["finished before the seat's next reply", [reply("first"), reply("second"), live], "second", "third"],
    ["finished and the message before it was deleted", [reply("second"), live], "second", "third"],
  ])("isn't mistaken for the seat's earlier reply that was saved late, when it %s", async (_, after, id, next) => {
    (await reading()).close();
    if (next) say(next);
    const base = _.includes("deleted") ? range(0, 2) : range(0, 3);
    const back = open(A, [...base, ...after, ...range(3, 6)]);
    back.following.settle();
    await layout();
    expect(topOf(back.pane, id)).toBe(-110);
  });

  it("falls back to the seat when no row has that ID", async () => {
    (await reading()).close();
    const back = open(A, [...range(0, 3), reply("renamed"), ...range(3, 6)]);
    await layout();
    expect(back.pane.top("renamed")).toBe(-110);
  });

  it.each<[string, Row[]]>([
    ["with the late earlier one", [reply("first"), reply("second")]],
    ["as the next one takes over its live row", [reply("first"), reply("second"), live]],
  ])("keeps its place on screen when it is saved %s", async (_, after) => {
    const { pane } = await reading();
    say("third");
    pane.render([...range(0, 3), ...after, ...range(3, 6)]);
    await layout();
    expect(pane.top("second")).toBe(-110);
  });
});

describe("scrolling between a swap of rows and its layout", () => {
  const say = (message_id: string | undefined) => emit("thread-event", { kind: "delta", thread_id: "c", project_id: "A", generation: 1, message_id, text: "x" });
  const reply = (id: string): Row => ({ id, seat: "c", h: 1500 });
  const live: Row = { live: "c", h: 1500 };
  let stop: () => void;
  beforeEach(() => { stop = observeThreads(() => {}); });
  afterEach(() => stop());

  const batches: [string, string | undefined, string, Row[]][] = [
    ["a late first reply and the second", "second", "second", [reply("first"), reply("second")]],
    ["the second as the third starts in its row", "second", "second", [reply("second"), live]],
    ["one whose ID wasn't known, as the next starts", undefined, "unnamed", [reply("unnamed")]],
  ];
  const rowsWith = (after: Row[]) => [...range(0, 3), ...after, ...range(3, 6)];
  // 760px into the reply, then the stream and the rows change without a layout.
  async function swapped(id: string | undefined, after: Row[]) {
    say(id);
    const { pane } = open(A, [...range(0, 3), live]);
    await layout();
    pane.scrollTo(1000);
    await layout();
    expect(pane.el.querySelector(".live")!.getBoundingClientRect().top).toBe(-760);
    say("third");
    pane.render(rowsWith(after));
    return pane;
  }

  const moves: [string, number, boolean][] = [["idle", 0, false], ["wheel", -48, true], ["scroll up", -48, false], ["scroll down", 48, false]];
  it.each(moves.flatMap(m => batches.map(b => [...m, ...b] as const)))("%s by %i moves only that far (wheel: %s) with %s", async (_, by, wheel, _batch, id, final, after) => {
    const pane = await swapped(id, after);
    if (wheel) pane.el.dispatchEvent(new WheelEvent("wheel", { deltaY: by }));
    if (by) pane.scrollTo(pane.el.scrollTop + by);
    for (let i = 0; i < 2; i++) {
      await layout();
      expect(pane.top(final)).toBe(-760 - by);
    }
  });

  it("saves the right place when the reader leaves before the layout", async () => {
    const after = [reply("second"), live];
    const pane = await swapped("second", after);
    pane.scrollTo(pane.el.scrollTop - 48);
    const back = open(A, rowsWith(after));
    await layout();
    expect(back.pane.top("second")).toBe(-712);
  });
});

describe("rows removed under the reader", () => {
  it("keeps the next message where it was as the page moves on", async () => {
    const first = open(A, range(0, 40));
    await layout();
    first.pane.scrollTo(170);
    first.close();
    const back = open(A, range(0, 40), { history: () => "older" });
    back.following.settle();
    await layout();
    expect(back.pane.top("m2")).toBe(-10);
    // m2 drops out. m3 can't stay 70px down with nothing above it, but nothing is skipped.
    back.pane.render(range(3, 43));
    back.following.settle();
    await layout();
    expect(back.pane.top("m3")).toBe(0);
    for (let i = 4; i < 9; i++) {
      back.pane.render(range(i, i + 40));
      back.following.settle();
      await layout();
      expect(back.pane.top("m" + i)).toBe(0);
    }
    back.close();
    const again = open(A, range(0, 50));
    await layout();
    expect(again.pane.top("m8")).toBe(0);
  });

  it("holds what is on screen when the row being read is deleted in the middle", async () => {
    const { pane } = open(A, range(0, 20));
    await layout();
    pane.scrollTo(250);
    pane.render(range(0, 20).filter(r => r.id !== "m3"));
    await layout();
    expect(pane.top("m4")).toBe(70);
  });

  it("goes to the nearest message left when nothing on screen is", async () => {
    const { pane } = open(A, range(0, 60));
    await layout();
    pane.scrollTo(810);
    pane.render(range(30, 70));
    await layout();
    expect(pane.top("m30")).toBe(0);
    pane.scrollTo(810);
    pane.render(range(100, 140));
    await layout();
    expect(pane.top("m100")).toBe(0);
    pane.scrollTo(810);
    pane.render(range(100, 105));
    await layout();
    expect(pane.top("m104")).toBe(20);
  });

  it("still goes to the exact place when the row drops out of an unverified preview", async () => {
    const first = open(A, range(0, 40));
    await layout();
    first.pane.scrollTo(170);
    first.close();
    let history: "loading" | "older" | "complete" = "loading";
    const loadOlder = vi.fn(() => { history = "loading"; });
    const back = open(A, range(0, 40), { history: () => history, loadOlder });
    await layout();
    back.pane.render(range(5, 45));
    await layout();
    back.following.settle();
    history = "older";
    back.following.settle();
    await layout();
    expect(loadOlder).toHaveBeenCalledTimes(1);
    history = "complete";
    back.pane.render(range(0, 45));
    back.following.settle();
    await layout();
    expect(back.pane.top("m2")).toBe(-10);
  });

  it("stays at the latest when the page moves on for a reader who follows it", async () => {
    const { pane } = open(A, range(0, 40));
    await layout();
    pane.render(range(5, 45));
    await layout();
    expect(pane.atBottom).toBe(true);
  });
});

describe("ownership", () => {
  it("never loads or refreshes for a superseded or deleted visit", async () => {
    for (const end of ["superseded", "deleted", "moved"] as const) {
      const place = chatPlace("g", "A");
      const first = open(place, range(0, 20));
      await layout();
      first.pane.scrollTo(170);
      first.close();
      const loadOlder = vi.fn();
      const refresh = vi.fn();
      const old = open(place, range(10, 20), { history: () => "older", loadOlder, refresh });
      if (end === "superseded") enter(place);
      if (end === "deleted") forgetHistory({ kind: "chat", id: "g" });
      if (end === "moved") chatIn("g", "B");
      old.following.settle();
      await layout();
      old.pane.scrollTo(90);
      old.pane.render(range(0, 20));
      old.following.settle();
      await layout();
      expect(loadOlder).not.toHaveBeenCalled();
      expect(refresh).not.toHaveBeenCalled();
      old.close();
      forgetHistory(null);
    }
  });

  it("hands a message still to be found to the copy that replaces it", async () => {
    jumpTo(A, "m2");
    const old = open(A, range(10, 20), { history: () => "loading" });
    await layout();
    const next = open(A, range(0, 20));
    old.close();
    await layout();
    expect(next.pane.top("m2")).toBe(10);
  });

  it("ignores a former visit after A, B, A", async () => {
    const first = open(A, range(0, 10));
    await layout();
    const late = vi.fn();
    const reply = first.visit.guard(late);
    const b = open(B, range(0, 10));
    const second = open(A, range(0, 10));
    await layout();
    second.pane.scrollTo(250);
    // The old component is still around, for example during its transition out.
    first.pane.scrollTo(0);
    reply();
    first.close();
    expect(late).not.toHaveBeenCalled();
    expect([first.visit.current, b.visit.current, second.visit.current]).toEqual([false, true, true]);
    second.close();
    const back = open(A, range(0, 10));
    await layout();
    expect(back.pane.top("m3")).toBe(-10);
  });

  it.each<[string, Place, Removal]>([
    ["its thread", threadPlace("t", "A"), { kind: "thread", id: "t" }],
    ["its project", threadPlace("t", "A"), { kind: "project", id: "A", threads: ["t"] }],
    ["its group's project", chatPlace("g", "A"), { kind: "project", id: "A" }],
    ["its chat", chatPlace("c", null), { kind: "chat", id: "c" }],
    ["the pairing", chatPlace("c", null), null],
  ])("forgets a conversation with %s, even while it is open", async (_, place, removal) => {
    const other = open(B, range(0, 10));
    await layout();
    other.pane.scrollTo(250);
    const gone = open(place, range(0, 10));
    await layout();
    gone.pane.scrollTo(250);
    jumpTo(place, "m1");
    forgetHistory(removal);
    expect(gone.visit.current).toBe(false);
    gone.pane.scrollTo(90);
    gone.close();
    expect(lastIn(place.projectId)).toBeUndefined();
    const again = open(place, range(0, 10));
    await layout();
    expect(again.pane.atBottom).toBe(true);
    other.close();
    const back = open(B, range(0, 10));
    await layout();
    expect(back.pane.atBottom).toBe(removal === null);
  });

  it("starts over when a chat moved to another project", async () => {
    const before = open(chatPlace("g", "A"), range(0, 10));
    await layout();
    before.pane.scrollTo(250);
    before.close();
    const after = open(chatPlace("g", "B"), range(0, 10));
    await layout();
    expect(after.pane.atBottom).toBe(true);
    expect(lastIn("A")).toBeUndefined();
  });

  it("remembers a bounded number of conversations and drops the least recent", async () => {
    const visit = async (id: string) => {
      const o = open(threadPlace(id, "A"), range(0, 10));
      await layout();
      const top = o.pane.el.scrollTop;
      o.pane.scrollTo(250);
      o.close();
      return top;
    };
    await visit("kept");
    await visit("dropped");
    for (let i = 0; i < MAX_PLACES - 1; i++) {
      await visit("t" + i);
      if (i === 5) expect(await visit("kept")).toBe(250);
    }
    expect(await visit("kept")).toBe(250);
    expect(await visit("dropped")).toBe(700);
  });
});

describe("jumping to a message", () => {
  it("opens it in its own conversation only, once", async () => {
    jumpTo(B, "m2");
    const a = open(A, range(0, 10));
    a.following.settle();
    await layout();
    expect(a.pane.atBottom).toBe(true);
    const b = open(B, range(0, 10));
    await layout();
    expect(b.pane.top("m2")).toBe(10);
    b.close();
    // From then on it is an ordinary place.
    const again = open(B, range(0, 12));
    await layout();
    expect(again.pane.top("m2")).toBe(10);
    again.pane.el.dispatchEvent(new Event("latest"));
    again.close();
    const latest = open(B, range(0, 12));
    await layout();
    expect(latest.pane.atBottom).toBe(true);
  });

  it("survives a remount that happens before the message has loaded", async () => {
    jumpTo(A, "m2");
    const first = open(A, range(5, 10), { history: () => "loading" });
    await layout();
    first.close();
    const back = open(A, range(0, 10));
    await layout();
    expect(back.pane.top("m2")).toBe(10);
  });

  it("still opens it when the older messages arrive after a load that failed", async () => {
    jumpTo(A, "m2");
    let history: "loading" | "older" | "complete" = "older";
    const loadOlder = vi.fn(() => { history = "loading"; });
    const { pane, following } = open(A, range(10, 20), { history: () => history, loadOlder });
    await layout();
    history = "older";
    for (let i = 0; i < 3; i++) {
      following.settle();
      await layout();
      expect(pane.atBottom).toBe(true);
    }
    expect(loadOlder).toHaveBeenCalledTimes(1);
    history = "complete";
    pane.render(range(0, 20));
    following.settle();
    await layout();
    expect(pane.top("m2")).toBe(10);
  });

  it("goes to the remembered place when the message was deleted", async () => {
    const first = open(A, range(0, 10));
    await layout();
    first.pane.scrollTo(250);
    first.close();
    jumpTo(A, "deleted");
    const back = open(A, range(0, 10));
    back.following.settle();
    await layout();
    expect(back.pane.top("m3")).toBe(-10);
  });
});

describe("with a real timeline", () => {
  function project(id: string, items: string[], over: Partial<ProjectChat> = {}): ProjectChat {
    return {
      coordinator: { id: "c" + id, project_id: id, account_id: "acct", generation: 1, status: "working", kind: "coordinator" },
      reviewer: null, coordinator_running: true, reviewer_running: false, decisions: [], has_older: false, unchanged: false, revision: "",
      items: items.map((x, i) => ({ id: x, kind: "assistant", thread_id: "c" + id, text: x, created_at: i })), ...over,
    } as unknown as ProjectChat;
  }
  // The hookup from the README, for one mount of a project chat.
  function chat(id: string) {
    const pane = new Pane();
    const timeline = new Timeline<ProjectChat>(id, false, () => pane.el);
    let visit: Visit | undefined;
    let following: Following | undefined;
    const stop = timeline.start();
    const render = async () => {
      const v = timeline.view;
      if (!v) {
        following?.stop();
        visit?.leave();
        following = visit = undefined;
        pane.render([]);
      } else {
        const live = Object.entries(timeline.live).map(([seat, text]) => ({ live: seat, h: text.length }));
        pane.render([...v.items.map(i => ({ id: i.id, h: i.id === "final" ? i.text.length : 80, seat: i.thread_id })), ...live]);
        visit ??= enter(projectPlace(id));
        following ??= visit.follow({
          scroller: pane.el, mine: ".user", refresh() {}, loadOlder: () => void timeline.older(true),
          history: () => historyOf(timeline.loading, timeline.verified, timeline.view?.has_older),
        });
        following.settle();
      }
      await layout();
    };
    const close = () => { following?.stop(); visit?.leave(); stop(); pane.el.remove(); };
    closers.push(close);
    return { pane, timeline, render, close };
  }
  const ids = Array.from({ length: 10 }, (_, i) => "m" + i);
  const event = (id: string, e: object) => emit("thread-event", { thread_id: "c" + id, project_id: id, account_id: "acct", generation: 1, ...e } as ThreadEvent);

  it("keeps a reader's place and stream in A while B's late read and A's reply arrive", async () => {
    let finishB!: (v: ProjectChat) => void;
    const read = vi.spyOn(api, "projectChat").mockImplementation(async id => project(id, ids));
    const a = chat("A");
    await vi.waitFor(() => expect(a.timeline.verified).toBe(true));
    event("A", { kind: "delta", text: "x".repeat(300), message_id: "final" });
    await a.render();
    a.pane.scrollTo(250);
    projectDraft("A").text = "unsent";
    a.close();

    read.mockImplementationOnce(() => new Promise(done => { finishB = done; }));
    const b = chat("B");
    await b.render();
    event("A", { kind: "delta", text: "x".repeat(100), message_id: "final" });
    b.close();

    const back = chat("A");
    await back.render();
    await vi.waitFor(() => expect(back.timeline.verified).toBe(true));
    await back.render();
    finishB(project("B", ids));
    await layout();
    expect(b.timeline.view).toBeNull();
    expect(back.pane.top("m3")).toBe(-10);
    expect(back.pane.el.querySelector(".live")!.getBoundingClientRect().height).toBe(400);
    // The reply finishes below the reader.
    event("A", { kind: "item", item: { id: "final", kind: "assistant", thread_id: "cA", text: "y".repeat(350), created_at: 99 } });
    await back.render();
    expect(back.pane.el.querySelector(".live")).toBeNull();
    expect(back.pane.top("m3")).toBe(-10);
    expect(projectDraft("A").text).toBe("unsent");
    expect(draftFor("ProjectChat:A").text).toBe("");
  });

  it("returns to the stream when the reader left while following it", async () => {
    vi.spyOn(api, "projectChat").mockImplementation(async id => project(id, ids));
    const a = chat("A");
    await vi.waitFor(() => expect(a.timeline.verified).toBe(true));
    event("A", { kind: "delta", text: "x".repeat(300) });
    await a.render();
    a.close();
    event("A", { kind: "delta", text: "x".repeat(300) });
    const back = chat("A");
    await vi.waitFor(() => expect(back.timeline.verified).toBe(true));
    await back.render();
    expect(back.pane.el.querySelector(".live")!.getBoundingClientRect().top).toBe(12);
  });

  it("restores the place after a reconnect that emptied the chat, and drops it when a row is gone", async () => {
    const read = vi.spyOn(api, "projectChat").mockImplementation(async id => project(id, ids));
    const a = chat("A");
    await vi.waitFor(() => expect(a.timeline.verified).toBe(true));
    await a.render();
    a.pane.scrollTo(250);
    read.mockRejectedValueOnce(new Error("not paired"));
    await a.timeline.refresh();
    expect(a.timeline.view).toBeNull();
    await a.render();
    emit("remote-reconnected");
    read.mockImplementation(async id => project(id, ids.filter(x => x !== "m3")));
    await a.timeline.refresh();
    await a.render();
    expect(a.pane.top("m4")).toBe(0);
  });

  it("keeps a message to open through failed verification, and opens it once back online", async () => {
    const read = vi.spyOn(api, "projectChat").mockImplementation(async id => project(id, ids.slice(6), { has_older: true }));
    const a = chat("A");
    await vi.waitFor(() => expect(a.timeline.verified).toBe(true));
    await a.render();
    a.close();
    projectDraft("A").text = "unsent";
    jumpTo(A, "m2");
    read.mockRejectedValue(new Error("network down"));
    const back = chat("A");
    for (let i = 0; i < 3; i++) {
      await back.timeline.refresh();
      await back.render();
      expect([back.timeline.verified, back.timeline.canAct, back.timeline.error]).toEqual([false, false, "Error: network down"]);
    }
    expect(read.mock.calls.every(([, limit]) => limit !== undefined)).toBe(true);
    read.mockImplementation(async (id, limit) => limit ? project(id, ids.slice(6), { has_older: true }) : project(id, ids));
    await back.timeline.refresh();
    await back.render();
    await vi.waitFor(() => expect(back.timeline.view?.items).toHaveLength(10));
    await back.render();
    expect(back.pane.top("m2")).toBe(10);
    expect(read.mock.calls.filter(([, limit]) => limit === undefined)).toHaveLength(1);
    expect(projectDraft("A").text).toBe("unsent");
  });

  it("asks for older rows of a cached tail once it is verified, and lands on the place", async () => {
    const read = vi.spyOn(api, "projectChat").mockImplementation(async id => project(id, ids));
    const a = chat("A");
    await vi.waitFor(() => expect(a.timeline.verified).toBe(true));
    await a.render();
    a.pane.scrollTo(170);
    a.close();
    historyCache.drop("project", "A");
    read.mockImplementation(async (id, limit) => limit ? project(id, ids.slice(6), { has_older: true }) : project(id, ids));
    const back = chat("A");
    await vi.waitFor(() => expect(back.timeline.verified).toBe(true));
    await back.render();
    await vi.waitFor(() => expect(back.timeline.view?.items).toHaveLength(10));
    await back.render();
    expect(back.pane.top("m2")).toBe(-10);
    expect(read.mock.calls.filter(([, limit]) => limit === undefined)).toHaveLength(1);
  });
});

describe("focus", () => {
  function root(...names: string[]) {
    const el = document.createElement("div");
    for (const name of names) {
      const box = document.createElement("textarea");
      box.dataset.keepFocus = name;
      box.value = "some text";
      el.append(box);
    }
    document.body.append(el);
    return el;
  }
  const box = (el: HTMLElement, i = 0) => el.children[i] as HTMLTextAreaElement;

  it("returns to the control and caret of each conversation, once, after a remount", () => {
    const first = enter(A);
    let el = root("search", "composer");
    let stop = first.trackFocus(el);
    box(el, 1).focus();
    box(el, 1).setSelectionRange(2, 5);
    // The quick switcher takes the focus, then goes away.
    const switcher = document.body.appendChild(document.createElement("input"));
    switcher.focus();
    stop();
    first.leave();
    el.remove();

    const other = enter(B);
    const otherRoot = root("composer");
    expect(other.restoreFocus(otherRoot)).toBe(false);
    other.leave();
    otherRoot.remove();

    const back = enter(A);
    el = root("search", "composer");
    stop = back.trackFocus(el);
    // Never away from a control that has it.
    expect(back.restoreFocus(el)).toBe(false);
    switcher.remove();
    expect(back.restoreFocus(el)).toBe(true);
    expect(document.activeElement).toBe(box(el, 1));
    expect([box(el, 1).selectionStart, box(el, 1).selectionEnd]).toEqual([2, 5]);
    box(el, 1).blur();
    expect(back.restoreFocus(el)).toBe(false);
    stop();
  });

  it.each(["stop, then leave", "leave only", "the next copy mounts first"])("keeps a caret that moved without a blur (%s)", order => {
    const first = enter(A);
    let el = root("composer");
    const stop = first.trackFocus(el);
    box(el).focus();
    box(el).setSelectionRange(3, 7, "backward");
    if (order === "stop, then leave") { stop(); first.leave(); }
    if (order === "leave only") { el.remove(); first.leave(); }
    const back = enter(A);
    el.remove();
    stop();
    first.leave();
    el = root("composer");
    expect(back.restoreFocus(el)).toBe(true);
    expect([box(el).selectionStart, box(el).selectionEnd, box(el).selectionDirection]).toEqual([3, 7, "backward"]);
  });

  it("does nothing for a former visit, a disabled control, or once the user clicked elsewhere", () => {
    const first = enter(A);
    const el = root("composer");
    const stop = first.trackFocus(el);
    box(el).focus();
    box(el).blur();
    stop();
    const second = enter(A);
    expect(first.restoreFocus(el)).toBe(false);
    box(el).disabled = true;
    expect(second.restoreFocus(el)).toBe(false);
    box(el).disabled = false;
    const end = second.trackFocus(el);
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true }));
    expect(second.restoreFocus(el)).toBe(false);
    end();
  });

  it("closes a rail back to its opener, or to the button that replaced it", async () => {
    const button = () => document.body.appendChild(document.createElement("button"));
    const rail = document.body.appendChild(document.createElement("aside"));
    const inner = rail.appendChild(document.createElement("button"));
    const focus = new RailFocus();
    const opener = button();
    opener.focus();
    focus.opening();
    inner.focus();
    expect(await focus.close(rail, () => rail.remove())).toBe(true);
    expect(document.activeElement).toBe(opener);

    focus.opening();
    document.body.append(rail);
    opener.remove();
    inner.focus();
    let shown: HTMLElement | undefined;
    expect(await focus.close(rail, () => { rail.remove(); shown = button(); }, () => shown)).toBe(true);
    expect(document.activeElement).toBe(shown);
  });

  it("leaves focus alone when it is outside the rail, moved on, or the rail reopened", async () => {
    const rail = document.body.appendChild(document.createElement("aside"));
    const inner = rail.appendChild(document.createElement("button"));
    const composer = document.body.appendChild(document.createElement("textarea"));
    const opener = document.body.appendChild(document.createElement("button"));
    const focus = new RailFocus();
    focus.opening(opener);
    composer.focus();
    expect(await focus.close(rail, () => {})).toBe(false);
    expect(document.activeElement).toBe(composer);

    focus.opening(opener);
    inner.focus();
    expect(await focus.close(rail, () => composer.focus())).toBe(false);
    expect(document.activeElement).toBe(composer);

    focus.opening(opener);
    inner.focus();
    const closing = focus.close(rail, () => inner.blur());
    focus.opening(opener);
    expect(await closing).toBe(false);
    expect(document.activeElement).toBe(document.body);
  });
});

describe("the way back", () => {
  it("finds the conversation last open in each project", () => {
    enter(A).leave();
    enter(chatPlace("g", "A")).leave();
    enter(threadPlace("t", "A")).leave();
    enter(B).leave();
    jumpTo(chatPlace("unopened", "A"), "m");
    expect(lastIn("A")).toEqual(threadPlace("t", "A"));
    expect(lastIn("A", ["project", "chat"])).toEqual(chatPlace("g", "A"));
    enter(A).leave();
    expect(lastIn("A")).toEqual(A);
    expect(lastIn("B")).toEqual(B);
    expect(lastIn(null)).toBeUndefined();
    forgetHistory({ kind: "project", id: "A", threads: ["t"] });
    expect(lastIn("A")).toBeUndefined();
  });

  it("doesn't return to a group that moved to another project", async () => {
    await chats.init();
    const group = chatPlace("g", "A");
    const relink = (project_id: string, association_generation: number) =>
      emit("chat-relinked", { chat_id: "g", previous_project_id: "A", project_id, association_generation });
    enter(A).leave();
    const visit = enter(group);
    jumpTo(group, "m");
    relink("A", 1);
    expect(visit.current).toBe(true);
    expect(lastIn("A")).toEqual(group);
    relink("B", 3);
    expect(visit.current).toBe(false);
    expect(lastIn("A")).toEqual(A);
    expect(lastIn("B")).toBeUndefined();
    const moved = enter(chatPlace("g", "B"));
    // A late event for the old project changes nothing.
    relink("A", 2);
    expect(moved.current).toBe(true);
    expect(lastIn("B")).toEqual(chatPlace("g", "B"));
  });

  it.each<[string, string | null, string | null]>([
    ["from Ask into a project", null, "A"],
    ["out of its project", "A", null],
  ])("forgets a chat that moved %s", async (_, from, to) => {
    await chats.init();
    const place = chatPlace("c", from);
    const first = open(place, range(0, 10));
    await layout();
    first.pane.scrollTo(250);
    jumpTo(place, "m1");
    const late = vi.fn();
    const reply = first.visit.guard(late);
    const relink = (project_id: string | null, association_generation: number) =>
      emit("chat-relinked", { chat_id: "c", previous_project_id: from, project_id, association_generation });
    relink(from, 1);
    expect(first.visit.current).toBe(true);
    expect(lastIn(from)).toEqual(place);
    relink(to, 2);
    expect(first.visit.current).toBe(false);
    reply();
    expect(late).not.toHaveBeenCalled();
    expect(lastIn(from)).toBeUndefined();
    first.close();
    const moved = open(chatPlace("c", to), range(0, 10));
    await layout();
    expect(moved.pane.atBottom).toBe(true);
    expect(lastIn(to)).toEqual(chatPlace("c", to));
  });

  it("ignores a delayed move that is older than what was read", async () => {
    await chats.init();
    const read = (association_generation: number, project_id: string) => vi.spyOn(api, "chatGet").mockResolvedValue(
      { chat: { id: "late", project_id, association_generation }, messages: [], seats: [] } as never);
    const relink = (project_id: string, association_generation: number) =>
      emit("chat-relinked", { chat_id: "late", previous_project_id: "X", project_id, association_generation });
    read(4, "A");
    await chats.open("late", "A");
    const visit = enter(chatPlace("late", "A"));
    await chats.open(null);
    relink("B", 3);
    expect(visit.current).toBe(true);
    expect(lastIn("A")).toEqual(chatPlace("late", "A"));
    // The event of the association that was read still updates the lists.
    projects.groupChats = { X: [{ id: "late", project_id: "X", association_generation: 3 } as never] };
    relink("A", 4);
    expect(projects.groupChats.X).toEqual([]);
    expect(visit.current).toBe(true);
    relink("B", 5);
    expect(visit.current).toBe(false);
    projects.groupChats = {};
  });

  it("keeps a bounded number of associations", () => {
    expect(associationRead("chat0", 4)).toBe(true);
    expect(associationRead("chat0", 3)).toBe(false);
    for (let i = 1; i < 128; i++) associationRead("chat" + i, 1);
    expect(associationRead("chat0", 3)).toBe(false);
    for (let i = 1; i < 129; i++) associationRead("other" + i, 1);
    expect(associationRead("chat0", 3)).toBe(true);
  });

  it("learns of a missed move when the chat is read, and skips places the caller rules out", async () => {
    await chats.init();
    enter(A).leave();
    enter(chatPlace("g", "A")).leave();
    expect(lastIn("A", undefined, place => place.id !== "g")).toEqual(A);
    vi.spyOn(api, "chatGet").mockResolvedValue({ chat: { id: "g", project_id: "B", association_generation: 4 }, messages: [], seats: [] } as never);
    await chats.open("g", "A");
    expect(lastIn("A")).toEqual(A);
    await chats.open(null);
  });

  it("maps conversations to views and back", () => {
    for (const place of [A, threadPlace("t", "A"), chatPlace("g", "A")]) expect(placeOf(viewOf(place))).toEqual(place);
    expect(viewOf(chatPlace("c", null))).toEqual({ kind: "ask" });
    expect(placeOf({ kind: "ask" }, { id: "c" })).toEqual(chatPlace("c", null));
    expect(placeOf({ kind: "ask" })).toBeNull();
    expect(placeOf({ kind: "project", id: "A", section: "board" })).toBeNull();
    expect(placeOf({ kind: "settings" })).toBeNull();
  });
});
