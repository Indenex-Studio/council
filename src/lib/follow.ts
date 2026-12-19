// Chats: when something new arrives, bring the start of the newest message into view (near the top)
// and stay there while its text streams in below, instead of dragging the view down line by line. Only
// while you're following along: if you scrolled up to read, nothing moves.

const reached = new WeakMap<HTMLElement, number>();

export function follow(scroller: HTMLElement | undefined, sel = "[data-item], .live") {
  if (!scroller) return;
  const max = scroller.scrollHeight - scroller.clientHeight;
  const prev = reached.get(scroller);
  const following = max - scroller.scrollTop < 240 || (prev !== undefined && scroller.scrollTop >= prev - 40);
  if (!following) return;
  const all = scroller.querySelectorAll<HTMLElement>(sel);
  const newest = all[all.length - 1];
  let target = max;
  if (newest) {
    const top = newest.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop;
    target = Math.min(max, Math.max(0, top - 12));
  }
  if (target > scroller.scrollTop) scroller.scrollTop = target;
  reached.set(scroller, Math.max(target, scroller.scrollTop));
}
