<script lang="ts">
  import { untrack } from "svelte";
  import { layout } from "./remote.svelte";
  import type { Following, History, Visit } from "./ui131/continuity";
  // Goes inside a chat's scroll area (as its last child). Opens the chat where it was left, or at the
  // bottom, and floats ▲ / ▼ buttons that jump between your own messages, plus ⤓ back to the latest.

  let { scroller, visit, rows, history, reveal, mine = ".user" }: {
    scroller: HTMLElement | undefined;
    visit: Visit;
    /** The rendered history, to notice when it changes. */
    rows: unknown;
    history: () => History;
    /** Load everything older. */
    reveal: () => void;
    mine?: string;
  } = $props();
  let atBottom = $state(true);
  let hasMine = $state(false);
  const bottom = () => scroller?.dispatchEvent(new Event("latest"));
  let following: Following | undefined;

  // A phone would open its keyboard.
  const restoreFocus = () => {
    if (scroller?.parentElement && !layout.narrow) visit.restoreFocus(scroller.parentElement);
  };
  $effect(() => {
    if (!scroller) return;
    const here = visit;
    const handle = untrack(() => here.follow({
      scroller: scroller!, mine, history, loadOlder: () => reveal(),
      refresh: (bottom, any) => {
        atBottom = bottom;
        hasMine = any;
      },
    }));
    following = handle;
    // The composer is beside the scroll area.
    const untracked = here.trackFocus(scroller.parentElement ?? scroller);
    return () => {
      untracked();
      handle.stop();
      following = undefined;
    };
  });
  $effect(() => {
    void rows;
    void history();
    untrack(() => {
      following?.settle();
      restoreFocus();
    });
  });

  /** Your messages above (dir -1) or below (dir 1) the top of the view. */
  function jump(dir: -1 | 1) {
    if (!scroller) return;
    const top = scroller.getBoundingClientRect().top;
    const els = [...scroller.querySelectorAll<HTMLElement>(mine)];
    const pos = (el: HTMLElement) => el.getBoundingClientRect().top - top;
    const target = dir < 0 ? els.filter((e) => pos(e) < -4).at(-1) : els.find((e) => pos(e) > 12);
    scroller.dispatchEvent(new Event("unpin"));
    if (target) scroller.scrollTo({ top: scroller.scrollTop + pos(target) - 8, behavior: "smooth" });
    else if (dir > 0) bottom();
  }
</script>

<div class="slot">
  {#if hasMine || !atBottom}
    <div class="jump" role="group" aria-label="Jump through the conversation">
      {#if hasMine}
        <button class="ghost" onclick={() => jump(-1)} title="Your previous message" aria-label="Your previous message">▲</button>
        <button class="ghost" onclick={() => jump(1)} title="Your next message" aria-label="Your next message">▼</button>
      {/if}
      {#if !atBottom}<button class="ghost" onclick={() => bottom()} title="Latest" aria-label="Jump to the latest">⤓</button>{/if}
    </div>
  {/if}
</div>

<style>
  .slot { position: sticky; bottom: 6px; align-self: flex-end; margin-top: auto; flex: none; height: 0; z-index: 2; }
  .jump { position: absolute; bottom: 0; right: 0; display: flex; flex-direction: column; gap: 2px; padding: 3px; background: var(--surface); border: 1px solid var(--border); border-radius: 999px; box-shadow: 0 2px 8px rgb(0 0 0 / 0.12); z-index: 2; opacity: 0.85; flex: none; }
  .jump:hover { opacity: 1; }
  .jump button { width: 28px; height: 28px; padding: 0; border-radius: 50%; font-size: 12px; line-height: 1; }
</style>
