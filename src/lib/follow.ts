export type ReadingPosition = { id: string; offset: number };
type History = {
  saved?: ReadingPosition;
  save: (position?: ReadingPosition) => void;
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
  let anchor: HTMLElement | undefined;
  let offset = 0;
  let hasMine = false;
  let dirty = true;
  const top = (el: HTMLElement) => el.getBoundingClientRect().top - s.getBoundingClientRect().top;
  const max = () => Math.max(0, s.scrollHeight - s.clientHeight);

  function remember() {
    // Rows are ordered vertically. Find the first visible one without measuring history.
    const rows = s.children;
    let lo = 0, hi = rows.length;
    const edge = s.getBoundingClientRect().top;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (rows[mid].getBoundingClientRect().bottom <= edge) lo = mid + 1;
      else hi = mid;
    }
    anchor = rows[lo] as HTMLElement | undefined;
    if (anchor) offset = top(anchor);
  }

  function pause() {
    typing = opening = following = false;
    focus = null;
    remember();
  }

  function scroll() {
    if (Math.abs(s.scrollTop - expected) > 0.5) {
      pause();
      // A scroll to the bottom and a new delta can land in the same frame.
      // The scroll event sees the new height even though the user reached
      // the previous end. Only resume on downward movement in that case.
      following = max() - s.scrollTop <= 1 ||
        (s.scrollTop > expected && Math.abs(previousEnd - s.scrollTop) <= 1);
      expected = s.scrollTop;
      if (following) history?.save();
      else if (anchor?.dataset.item) history?.save({ id: anchor.dataset.item, offset });
    }
    refresh(max() - s.scrollTop < 60, hasMine);
  }

  function layout() {
    if (!s.isConnected) return;
    const previous = newest;
    if (dirty) {
      dirty = false;
      newest = Array.from(s.querySelectorAll<HTMLElement>(":scope > [data-item], :scope > .live")).at(-1);
      hasMine = !!s.querySelector(mine);
    }
    const end = max();
    // ResizeObserver can run before the queued scroll event in this frame.
    if (end >= previousEnd && Math.abs(s.scrollTop - expected) > 0.5) scroll();
    previousEnd = end;
    let target = s.scrollTop;
    if (focus) {
      const el = s.querySelector<HTMLElement>(`[data-item="${CSS.escape(focus)}"]`);
      if (el) {
        focus = null;
        if (saved) target += top(el) - saved.offset;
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
      target += Math.max(0, top(newest) - 12);
    } else if (anchor) {
      // A final row can replace the live node while the reader is inside it.
      if (!anchor.isConnected && anchor === previous && previous.matches(".live")) anchor = newest;
      if (anchor?.isConnected) target += top(anchor) - offset;
    }
    target = Math.max(0, Math.min(end, target));
    if (Math.abs(target - s.scrollTop) > 0.5) s.scrollTop = target;
    expected = s.scrollTop;
    if ((!following || typing) && !focus) remember();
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
  s.addEventListener("unpin", pause, options);
  s.addEventListener("wheel", e => { if (e.deltaY < 0) pause(); }, options);
  s.addEventListener("touchmove", pause, options);
  s.addEventListener("latest", () => {
    focus = null;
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
