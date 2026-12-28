import { streamVersion } from "./timeline.svelte";

/** `live` is a place inside a reply that was still being written: `message`, or without a known ID the
 * first one from that seat after `id`. */
export type ReadingPosition = { id: string; offset: number; live?: { seat: string; offset: number; message?: string } };

const itemRow = (s: HTMLElement, id: string) => s.querySelector<HTMLElement>(`[data-item="${CSS.escape(id)}"]`) ?? undefined;
// The ID a reply will be saved under, while it is still being written.
const writing = (row: HTMLElement) => row.matches(".live") ? streamVersion(row.dataset.seat ?? "")?.messageId : undefined;
/** The message in a row, or the first one in a row that groups several. */
const message = (el: Element) => {
  const row = el.matches("[data-item]") ? el : el.querySelector("[data-item]");
  return row instanceof HTMLElement ? row : undefined;
};

/** The row a position refers to now, and where its top belongs. The reply may have finished since. */
export function locate(s: HTMLElement, at: ReadingPosition): { row: HTMLElement; offset: number } | undefined {
  const row = itemRow(s, at.id);
  if (at.live) {
    const { seat, offset, message } = at.live;
    // An earlier reply from the same seat can arrive late, so go by the ID where there is one.
    const live = [...s.querySelectorAll<HTMLElement>(":scope > .live[data-seat]")].find(el => el.dataset.seat === seat);
    const exact = message === undefined ? undefined : itemRow(s, message) ?? (live && writing(live) === message ? live : undefined);
    if (exact) return { row: exact, offset };
    for (let el = row?.nextElementSibling; el; el = el.nextElementSibling) {
      if (!(el instanceof HTMLElement) || el.dataset.seat !== seat) continue;
      if (el.dataset.item || (el === live && (!message || !writing(el)))) return { row: el, offset };
    }
  }
  return row ? { row, offset: at.offset } : undefined;
}
type History = {
  saved?: ReadingPosition;
  /** Without a position: at the latest. `moved` is false when rows were replaced under a reader who did nothing. */
  save: (position?: ReadingPosition, moved?: boolean) => void;
  reveal?: () => void;
};

// One owner for opening, following and reading. Observe row sizes after layout:
// Markdown can replace its whole subtree on every token without changing height.
export function follow(s: HTMLElement, mine: string, focus: string | null,
  refresh: (bottom: boolean, hasMine: boolean) => void, history?: History) {
  const saved = focus ? undefined : history?.saved;
  focus ??= saved?.id ?? null;
  let reveal = history?.reveal;
  let opening = !focus;
  let following = !focus;
  let typing = false;
  let expected = s.scrollTop;
  let previousEnd = 0;
  let newest: HTMLElement | undefined;
  let pinnedFinal: HTMLElement | undefined;
  let pinnedOffset = 0;
  const knownItems = new Set<string>();
  // Last laid-out content coordinates, independent of any pending scroll.
  const liveSeats = new Map<string, { row: HTMLElement; start: number; bottom: number; message?: string }>();
  let anchor: HTMLElement | undefined;
  let offset = 0;
  // In case the anchor's row is removed: the reply it was, the rows in order, and those below it on screen.
  let anchorMessage: string | undefined;
  let order: HTMLElement[] = [];
  let onScreen: { row: HTMLElement; top: number }[] = [];
  let hasMine = false;
  let dirty = true;
  const top = (el: HTMLElement) => el.getBoundingClientRect().top - s.getBoundingClientRect().top;
  const max = () => Math.max(0, s.scrollHeight - s.clientHeight);

  function remember() {
    find();
    onScreen = [];
    let el: Element | null | undefined = anchor;
    while (el && el.parentElement !== s) el = el.parentElement;
    for (el = el?.nextElementSibling; el instanceof HTMLElement; el = el.nextElementSibling) {
      const y = top(el);
      if (y >= s.clientHeight) break;
      onScreen.push({ row: el, top: y });
    }
  }

  function find() {
    // A scroll event can arrive after the DOM swap but before layout. Hit-test
    // the old live rows at the new scroll position, before resolving their IDs.
    if (liveSeats.size) {
      for (const { row, start, bottom, message } of liveSeats.values()) {
        if (start <= s.scrollTop + 12.5 && bottom > s.scrollTop + 6) {
          anchor = row;
          offset = start - s.scrollTop;
          // The reply that was laid out here, also when its ID isn't known. The stream can
          // already be at the seat's next one.
          anchorMessage = message;
          return;
        }
      }
    }
    // Rows are ordered vertically. Find the first visible one without measuring history.
    const rows = s.children;
    let lo = 0, hi = rows.length;
    const edge = s.getBoundingClientRect().top;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (rows[mid].getBoundingClientRect().bottom <= edge + 6) lo = mid + 1;
      else hi = mid;
    }
    anchor = rows[lo] as HTMLElement | undefined;
    // Ask lays replies side by side. Save the visible reply ID, not the
    // anonymous grid or the preceding prompt (which can be screens away).
    if (anchor?.classList.contains("panels")) {
      const pane = anchor.getBoundingClientRect();
      const replies = anchor.querySelectorAll<HTMLElement>(":scope > [data-item]");
      anchor = Array.from(replies).find(reply => {
        const box = reply.getBoundingClientRect();
        return box.right > pane.left && box.left < pane.right && box.bottom > edge;
      }) ?? anchor;
    }
    if (anchor) offset = top(anchor);
    anchorMessage = anchor && writing(anchor);
  }

  // Tool runs, notes and unfinished replies have no lasting ID. Save such a place by the
  // next message when that is in view, else by the one before. Replies being written above
  // it can still grow, so then save the place inside the nearest one as well.
  function reading(): ReadingPosition | undefined {
    if (!anchor) return;
    if (anchor.dataset.item) return { id: anchor.dataset.item, offset };
    let next: HTMLElement | undefined;
    for (let el = anchor.nextElementSibling; el && !next; el = el.nextElementSibling) next = message(el);
    if (next && top(next) < s.clientHeight) return { id: next.dataset.item!, offset: top(next) };
    let live: HTMLElement | undefined;
    for (let el: Element | null = anchor; el; el = el.previousElementSibling) {
      const row = message(el);
      // For the row being read, what was laid out counts, as in `find`.
      if (row) return { id: row.dataset.item!, offset: top(row), live: live && { seat: live.dataset.seat!,
        ...(live === anchor ? { offset, message: anchorMessage } : { offset: top(live), message: writing(live) }) } };
      if (!live && el instanceof HTMLElement && el.matches(".live[data-seat]")) live = el;
    }
    return next && { id: next.dataset.item!, offset: top(next) };
  }

  function pause() {
    pinnedFinal = undefined;
    typing = opening = following = false;
    focus = null;
    remember();
  }

  function clamped(end: number) {
    return end < previousEnd && expected >= end && s.scrollTop >= end - 1;
  }

  function scroll() {
    // A browser clamp can deliver its scroll event before ResizeObserver.
    // Keep the pre-swap anchor until layout resolves its replacement.
    if (clamped(max())) return;
    if (Math.abs(s.scrollTop - expected) > 0.5) {
      pause();
      // A scroll to the bottom and a new delta can land in the same frame.
      // The scroll event sees the new height even though the user reached
      // the previous end. Only resume on downward movement in that case.
      following = max() - s.scrollTop <= 1 ||
        (s.scrollTop > expected && Math.abs(previousEnd - s.scrollTop) <= 1);
      expected = s.scrollTop;
      if (following) history?.save();
      else {
        const at = reading();
        if (at) history?.save(at);
      }
    }
    refresh(max() - s.scrollTop < 60, hasMine);
  }

  function layout() {
    if (!s.isConnected) return;
    const end = max();
    // ResizeObserver may beat the scroll event. Consume the user's movement
    // while the previous live rows and their geometry are still available.
    if (!focus && !clamped(end) && Math.abs(s.scrollTop - expected) > 0.5) scroll();
    previousEnd = end;
    let replaced = false;
    if (dirty) {
      dirty = false;
      const rows = Array.from(s.querySelectorAll<HTMLElement>(":scope > [data-item], :scope > .live"));
      const previous = newest;
      newest = rows.at(-1);
      hasMine = !!s.querySelector(mine);

      // A seat can finish above another seat that is still streaming. Only
      // hand off to a newly persisted reply for that seat, never its history.
      function replacement(row: HTMLElement) {
        const { item, seat } = row.dataset;
        if (item) return itemRow(s, item);
        if (!seat) return;
        const id = row === anchor ? anchorMessage : liveSeats.get(seat)?.message;
        const exact = id === undefined ? undefined : itemRow(s, id);
        return exact ?? rows.find(el => el.dataset.seat === seat && el.dataset.item &&
          !knownItems.has(el.dataset.item));
      }
      // The nearest row that is left, where it was on screen. The page of history moves on as
      // messages arrive, so the row being read can drop out at the top.
      function neighbour(gone: HTMLElement) {
        const left = (el: HTMLElement) => {
          const row = message(el) ?? el;
          const now = s.contains(row) ? row : replacement(row);
          return now?.matches("[data-item], .live") ? now : undefined;
        };
        for (const { row, top } of onScreen) {
          const now = left(row);
          if (now) return { row: now, offset: top };
        }
        const at = order.findIndex(el => el === gone || el.contains(gone));
        const near = order.slice(at + 1).map(left).find(Boolean) ?? order.slice(0, Math.max(0, at)).reverse().map(left).find(Boolean) ?? rows[0];
        return near && { row: near, offset: 0 };
      }
      // The same live row can already hold the seat's next reply, with the one being read saved above it.
      const finished = anchor?.matches(".live") && anchorMessage !== undefined ? itemRow(s, anchorMessage) : undefined;
      if (anchor && (finished || !s.contains(anchor))) {
        const row = finished ?? replacement(anchor);
        const next = row ? { row, offset } : neighbour(anchor);
        anchor = next?.row;
        if (next) offset = next.offset;
        replaced = !!anchor;
      }
      order = Array.from(s.children).filter((el): el is HTMLElement => el instanceof HTMLElement);
      // Both streams may finish before this layout. The last row can be the
      // sibling's saved reply even when no live nodes remain. Only pin across
      // completions of previously visible streams, never across a new turn.
      if (pinnedFinal && !s.contains(pinnedFinal)) pinnedFinal = replacement(pinnedFinal);
      if (previous?.matches(".live") && !s.contains(previous)) {
        const final = replacement(previous);
        const seat = newest?.dataset.seat;
        const followed = liveSeats.get(previous.dataset.seat ?? "");
        if (following && !typing && final && followed && seat && liveSeats.has(seat) &&
            (newest === final || seat !== previous.dataset.seat)) {
          // A short reply may still be near the bottom, far from the 12px inset.
          pinnedOffset = followed.start - expected;
          pinnedFinal = final;
        } else if (newest !== final) {
          pinnedFinal = undefined;
        }
      } else if (newest !== previous && (!newest?.dataset.item || newest.dataset.item !== previous?.dataset.item)) {
        pinnedFinal = undefined;
      }
      knownItems.clear();
      liveSeats.clear();
      for (const row of rows) {
        if (row.dataset.item) knownItems.add(row.dataset.item);
        else if (row.dataset.seat) liveSeats.set(row.dataset.seat, { row, start: 0, bottom: 0 });
      }
    }
    // Only the active seats need pre-swap geometry. Read it after layout and
    // before writing scrollTop, never in response to individual text mutations.
    if (liveSeats.size) {
      const origin = s.getBoundingClientRect().top - s.scrollTop;
      for (const live of liveSeats.values()) {
        const rect = live.row.getBoundingClientRect();
        live.start = rect.top - origin;
        live.bottom = rect.bottom - origin;
        live.message = writing(live.row) ?? live.message;
      }
    }
    let target = s.scrollTop;
    if (focus) {
      const at = locate(s, saved ?? { id: focus, offset: 0 });
      if (at) {
        const el = at.row;
        focus = null;
        if (saved) target += top(el) - at.offset;
        else {
          target += top(el) + (el.offsetHeight - s.clientHeight) / 2;
          el.classList.add("flash");
          setTimeout(() => el.classList.remove("flash"), 2200);
        }
      } else if (reveal) {
        // Pagination also emits unpin. Keep the requested position for that load.
        const requested = focus;
        reveal();
        reveal = undefined;
        focus = requested;
      }
    } else if (opening && newest && !typing) {
      opening = false;
      target = newest.matches(".live") ? target + top(newest) - 12 : end;
    } else if (following && newest && !typing) {
      // Catch up only as far as the start of this reply, even on a large first delta.
      target += pinnedFinal?.isConnected ? top(pinnedFinal) - pinnedOffset : Math.max(0, top(newest) - 12);
    } else if (anchor?.isConnected) {
      target += top(anchor) - offset;
    }
    target = Math.max(0, Math.min(end, target));
    if (Math.abs(target - s.scrollTop) > 0.5) s.scrollTop = target;
    expected = s.scrollTop;
    if ((!following || typing) && !focus) remember();
    // Saved only now: the edge of the scroll range can keep a row from its place.
    const at = replaced && !following && !focus ? reading() : undefined;
    if (at) history?.save(at, false);
    refresh(end - expected < 60, hasMine);
  }

  const resize = new ResizeObserver(layout);
  resize.observe(s);
  for (const row of s.children) resize.observe(row);
  const mutations = new MutationObserver(records => {
    for (const record of records) {
      for (const node of record.removedNodes) if (node instanceof HTMLElement) resize.unobserve(node);
      for (const node of record.addedNodes) if (node instanceof HTMLElement) resize.observe(node);
    }
    dirty = true;
    // Removals alone don't notify ResizeObserver. Re-observe the viewport
    // to get one post-layout callback even for an equal-size replacement.
    resize.unobserve(s);
    resize.observe(s);
  });
  mutations.observe(s, { childList: true });

  const events = new AbortController();
  const options = { signal: events.signal, passive: true };
  s.addEventListener("scroll", scroll, options);
  s.addEventListener("before-final", scroll, options);
  s.addEventListener("unpin", pause, options);
  s.addEventListener("wheel", e => { if (e.deltaY < 0) pause(); }, options);
  s.addEventListener("touchmove", pause, options);
  s.addEventListener("latest", () => {
    focus = null;
    pinnedFinal = undefined;
    typing = opening = false;
    following = true;
    s.scrollTop = expected = max();
    history?.save();
    refresh(true, hasMine);
  }, options);
  s.parentElement?.addEventListener("input", e => {
    if (!(e.target instanceof HTMLTextAreaElement)) return;
    if (!typing && e.target.value) remember();
    typing = !!e.target.value;
  }, options);
  s.addEventListener("sent", () => {
    pinnedFinal = undefined;
    typing = opening = false;
    // A send can resolve after its own message was already rendered.
    if (following) {
      resize.unobserve(s);
      resize.observe(s);
    }
  }, options);
  return () => {
    events.abort();
    mutations.disconnect();
    resize.disconnect();
  };
}
