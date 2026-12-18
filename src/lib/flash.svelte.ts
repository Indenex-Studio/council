// Messages that clear themselves: long enough to read, then gone (5–12 s by length).

export function readMs(text: string): number {
  return Math.min(12_000, Math.max(5_000, 3_000 + text.length * 50));
}

export class Flash {
  text = $state<string | null>(null);
  #timer: ReturnType<typeof setTimeout> | undefined;

  set(v: string | null) {
    clearTimeout(this.#timer);
    this.text = v;
    if (v) this.#timer = setTimeout(() => (this.text = null), readMs(v));
  }
}

/** For a component's own error variable: clear it a few seconds after it is set. Call during
 *  component setup, e.g. `autoClear(() => err, () => (err = null))`. */
export function autoClear(get: () => string | null | undefined, clear: () => void) {
  $effect(() => {
    const v = get();
    if (!v) return;
    const t = setTimeout(clear, readMs(v));
    return () => clearTimeout(t);
  });
}
