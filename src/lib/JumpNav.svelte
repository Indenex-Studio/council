<script lang="ts">
  // Goes inside a chat's scroll area (as its last child). Opens the chat at the bottom, and floats
  // ▲ / ▼ buttons that jump between your own messages, plus ⤓ back to the latest.

  let { scroller, mine = ".user", key = "" }: { scroller: HTMLElement | undefined; mine?: string; key?: string } = $props();
  let atBottom = $state(true);
  let hasMine = $state(false);
  let pinUntil = 0;

  const bottom = (smooth = false) => scroller?.scrollTo({ top: scroller.scrollHeight, behavior: smooth ? "smooth" : "auto" });

  function refresh() {
    if (!scroller) return;
    atBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 60;
    hasMine = !!scroller.querySelector(mine);
  }

  /** Your messages above (dir -1) or below (dir 1) the top of the view. */
  function jump(dir: -1 | 1) {
    if (!scroller) return;
    const top = scroller.getBoundingClientRect().top;
    const els = [...scroller.querySelectorAll<HTMLElement>(mine)];
    const pos = (el: HTMLElement) => el.getBoundingClientRect().top - top;
    const target = dir < 0 ? els.filter((e) => pos(e) < -4).at(-1) : els.find((e) => pos(e) > 12);
    if (target) scroller.scrollTo({ top: scroller.scrollTop + pos(target) - 8, behavior: "smooth" });
    else if (dir > 0) bottom(true);
  }

  // Opening (or switching) a chat: stay pinned to the bottom while its messages load in.
  $effect(() => {
    void key;
    pinUntil = Date.now() + 2500;
    queueMicrotask(() => bottom());
  });

  // (An effect, not onMount: the scroll element may be bound after this mounts.)
  $effect(() => {
    if (!scroller) return;
    const s = scroller;
    const stopPin = () => (pinUntil = 0);
    const mo = new MutationObserver(() => {
      if (Date.now() < pinUntil) bottom();
      refresh();
    });
    mo.observe(s, { childList: true, subtree: true, characterData: true });
    s.addEventListener("scroll", refresh, { passive: true });
    s.addEventListener("wheel", stopPin, { passive: true });
    s.addEventListener("touchmove", stopPin, { passive: true });
    refresh();
    return () => {
      mo.disconnect();
      s.removeEventListener("scroll", refresh);
      s.removeEventListener("wheel", stopPin);
      s.removeEventListener("touchmove", stopPin);
    };
  });
</script>

{#if hasMine || !atBottom}
  <div class="jump" role="group" aria-label="Jump through the conversation">
    {#if hasMine}
      <button class="ghost" onclick={() => jump(-1)} title="Your previous message" aria-label="Your previous message">▲</button>
      <button class="ghost" onclick={() => jump(1)} title="Your next message" aria-label="Your next message">▼</button>
    {/if}
    {#if !atBottom}<button class="ghost" onclick={() => bottom(true)} title="Latest" aria-label="Jump to the latest">⤓</button>{/if}
  </div>
{/if}

<style>
  .jump { position: sticky; bottom: 6px; align-self: flex-end; margin-top: auto; display: flex; flex-direction: column; gap: 2px; padding: 3px; background: var(--surface); border: 1px solid var(--border); border-radius: 999px; box-shadow: 0 2px 8px rgb(0 0 0 / 0.12); z-index: 2; opacity: 0.85; flex: none; }
  .jump:hover { opacity: 1; }
  .jump button { width: 28px; height: 28px; padding: 0; border-radius: 50%; font-size: 12px; line-height: 1; }
</style>
