<script lang="ts">
  import { untrack } from "svelte";
  // Goes at the top of a chat's scroll area while there is older history. Loads the next page when the reader
  // scrolls up to within a screen of the top. The button remains for the keyboard, and to try again after an error.

  let { scroller, loading, error, load }: {
    scroller: HTMLElement | undefined;
    loading: boolean;
    /** After a failure only the button tries again, until some read succeeds. Every notch of the wheel would otherwise. */
    error: unknown;
    load: () => void;
  } = $props();
  // Stays set through a load, so that a page that adds little height, such as one folded run, is followed by the next.
  let wanted = false;
  // `error` can clear itself, so remember that our own load failed until a later read succeeds.
  let asked = false, failed = false;

  function check() {
    if (!wanted || loading) return;
    // Without a height the chat isn't on screen.
    if (error || failed || !scroller?.clientHeight || scroller.scrollTop > scroller.clientHeight) wanted = false;
    else more();
  }
  function more() {
    asked = true;
    load();
  }
  function want() {
    wanted = true;
    check();
  }

  $effect(() => {
    if (!scroller) return;
    const s = scroller;
    let last = s.scrollTop, finger: number | undefined;
    let quiet: ReturnType<typeof setTimeout> | undefined;
    const events = new AbortController();
    const options = { signal: events.signal, passive: true };
    // The wheel and a finger also count where there is nothing left to scroll.
    s.addEventListener("wheel", e => { if (e.deltaY < 0 && !e.ctrlKey) want(); }, options);
    s.addEventListener("touchstart", e => { finger = e.touches[0]?.clientY; }, options);
    s.addEventListener("touchmove", e => {
      const y = e.touches[0]?.clientY;
      if (finger !== undefined && y > finger) want();
      finger = y;
    }, options);
    // Keys, the scrollbar, momentum and the jump buttons. Keeping the place would cut a smooth scroll short, so wait
    // for it to end. Sitting at the end is following a reply, not scrolling up.
    s.addEventListener("scroll", () => {
      const up = s.scrollTop < last && s.scrollHeight - s.clientHeight - s.scrollTop > 1;
      last = s.scrollTop;
      if (!up && quiet === undefined) return;
      clearTimeout(quiet);
      quiet = setTimeout(() => { quiet = undefined; want(); }, 120);
    }, options);
    return () => {
      events.abort();
      clearTimeout(quiet);
    };
  });
  $effect(() => {
    if (loading) return;
    untrack(() => {
      if (asked || !error) failed = !!error;
      asked = false;
      check();
    });
  });
</script>

<button class="ghost small older" disabled={loading} onclick={more}>Load older messages</button>
