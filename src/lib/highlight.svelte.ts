// Syntax highlighting, loaded with the first code preview instead of at startup: highlight.js is about
// a fifth of the app's own script, and most sessions start in a chat.
type Highlighter = typeof import("highlight.js/lib/common").default;

let ready = $state.raw<Highlighter | null>(null);
let loading: Promise<void> | null = null;

/** The highlighter, or null until `loadHighlighter` has finished. */
export function highlighter(): Highlighter | null {
  return ready;
}

/** Starts loading unless it is loaded or under way. Never rejects: without it code stays readable,
 *  just uncoloured, and the next code shown tries again (a paired device can lose its connection). */
export function loadHighlighter(): Promise<void> {
  return (loading ??= import("highlight.js/lib/common").then(
    (m) => void (ready = m.default),
    () => void (loading = null),
  ));
}
