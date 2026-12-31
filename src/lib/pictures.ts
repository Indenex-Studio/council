// The pictures of one chat, so the full-window viewer can move between them. An element with
// `data-pictures` holds a set: a conversation, the images on a decision card, or those waiting to be sent.
export interface Shown { src: string; alt?: string; caption?: string; vector?: boolean }

const shown = new WeakMap<Element, () => Shown | undefined>();

/** Use as {@attach picture(() => …)} on the button that opens the picture. Undefined is no picture, such as a video. */
export const picture = (get: () => Shown | undefined) => (button: Element) => {
  shown.set(button, get);
  return () => { shown.delete(button); };
};

/** The pictures in the same set as this button, from the top of the chat down, and which one is its own. */
export function picturesAround(button?: Element | null): { all: Shown[]; at: number } {
  const all: Shown[] = [];
  let at = -1;
  for (const b of button?.closest("[data-pictures]")?.querySelectorAll("button") ?? []) {
    const p = shown.get(b)?.();
    if (!p) continue;
    if (b === button) at = all.length;
    all.push(p);
  }
  return at < 0 ? { all: [], at: 0 } : { all, at };
}
