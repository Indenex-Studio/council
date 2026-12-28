<script module lang="ts">
  import type { ReadingPosition } from "./follow";
  import { onForget } from "./historyCache";
  // Only remember reading positions, never pin a returning reader to yesterday's bottom.
  const positions = new Map<string, ReadingPosition>();
  onForget(removal => {
    if (removal) positions.delete(removal.kind + ":" + removal.id);
    else positions.clear();
  });
</script>
<script lang="ts">
  import { follow } from "./follow";
  import { untrack } from "svelte";
  import { app } from "./state.svelte";
  // Goes inside a chat's scroll area (as its last child). Opens the chat at the bottom, and floats
  // ▲ / ▼ buttons that jump between your own messages, plus ⤓ back to the latest.

  let { scroller, mine = ".user", key = "", reveal }: { scroller: HTMLElement | undefined; mine?: string; key?: string; reveal?: () => void } = $props();
  const conversation = $derived(key);
  let atBottom = $state(true);
  let hasMine = $state(false);
  const bottom = () => scroller?.dispatchEvent(new Event("latest"));

  $effect(() => {
    const id = conversation;
    if (!scroller) return;
    const focus = untrack(() => app.focusItem);
    if (focus) app.focusItem = null;
    return follow(scroller, mine, focus, (bottom, any) => {
      atBottom = bottom;
      hasMine = any;
    }, {
      saved: positions.get(id),
      reveal: () => reveal?.(),
      save(position) {
        positions.delete(id);
        if (!position) return;
        positions.set(id, position);
        if (positions.size > 64) positions.delete(positions.keys().next().value!);
      },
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
