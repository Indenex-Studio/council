<script lang="ts">
  // The matching records as rows or picture cards. Only what is near the screen is drawn, so length doesn't matter.
  import { onMount, tick } from "svelte";
  import Basis from "../../lib/design/Basis.svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import { capital, windowOf, type Row } from "../../lib/design/encyclopedia";
  import type { Studio } from "../../lib/design/studio.svelte";
  let { studio, rows, cards, missing }: { studio: Studio; rows: Row[]; cards: boolean; missing: boolean } = $props();

  let box: HTMLDivElement;
  let width = $state(0), top = $state(0), view = $state(typeof innerHeight === "undefined" ? 900 : innerHeight);
  const columns = $derived(cards ? Math.max(1, Math.floor((width + 16) / (width < 460 ? 160 : 216))) : 1);
  const height = $derived(cards ? 246 : 72);
  const part = $derived(windowOf(rows.length, columns, height, top, view, cards ? 2 : 6));
  const media = $derived(new Map((studio.snapshot?.media ?? []).map(m => [m.id, m])));
  function measure() { if (box) { top = box.getBoundingClientRect().top; view = innerHeight; width = box.clientWidth; } }
  // Which ancestor scrolls depends on the width, so listen for any (scroll events don't bubble, but are captured).
  onMount(() => {
    measure();
    window.addEventListener("scroll", measure, { capture: true, passive: true });
    window.addEventListener("resize", measure);
    const sized = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    sized?.observe(box);
    return () => { window.removeEventListener("scroll", measure, { capture: true }); window.removeEventListener("resize", measure); sized?.disconnect(); };
  });
  $effect(() => { void rows; void cards; void tick().then(measure); });

  function keys(e: KeyboardEvent) {
    const step = ({ ArrowDown: columns, ArrowUp: -columns, ArrowRight: cards ? 1 : 0, ArrowLeft: cards ? -1 : 0 } as Record<string, number>)[e.key];
    const at = (e.target as HTMLElement).closest<HTMLElement>("[data-at]");
    if (!step || !at) return;
    e.preventDefault();
    box.querySelector<HTMLElement>(`[data-at="${+at.dataset.at! + step}"]`)?.focus();
  }
  const about = (r: Row["record"]) => [capital(r.kind), r.profession && r.profession + (r.rank !== undefined ? `, rank ${r.rank}` : ""), r.location ?? r.station].filter(Boolean).join(" · ");
  const picture = (r: Row["record"]) => r.media?.map(id => media.get(id)).find(m => m);
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="list" class:cards bind:this={box} role="list" aria-label="Records" onkeydown={keys} style:height="{part.size}px">
  <div class="window" role="presentation" style:transform="translateY({part.offset}px)" style:--columns={columns}>
    {#each rows.slice(part.start, part.end) as row, i (row.record.id)}
      {@const r = row.record}
      <div role="listitem" aria-setsize={rows.length} aria-posinset={part.start + i + 1}>
        <button data-at={part.start + i} onclick={() => studio.openId(r.id)}>
          {#if cards}
            {@const m = picture(r)}
            <span class="art">{#if m}<Picture {studio} media={m} />{:else}<span class="muted">No picture yet</span>{/if}</span>
          {/if}
          <span class="what"><b>{r.title}</b><span>{about(r)}</span></span>
          {#if !cards && missing}<span class="unknown">{row.missing.join(" · ")}</span>{/if}
          <span class="state"><Basis state={r.state} /></span>
        </button>
      </div>
    {/each}
  </div>
</div>

<style>
  .window { display: grid; grid-template-columns: repeat(var(--columns), minmax(0, 1fr)); }
  [role="listitem"] { height: 72px; min-width: 0; }
  button { width: 100%; height: 100%; display: flex; align-items: center; gap: 18px; text-align: left; border: none; border-bottom: 1px solid var(--border); border-radius: 0; background: transparent; padding: 0 12px; }
  .what { display: grid; gap: 3px; min-width: 0; flex: 1 1 50%; }
  .what b { font-size: 16px; font-weight: 600; }
  .what b, .what span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .what span { font-size: 14px; color: var(--muted); }
  .unknown { flex: 1 1 40%; min-width: 0; font-size: 14px; color: var(--muted); display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
  .state { flex: none; min-width: 78px; text-align: right; }
  .cards .window { column-gap: 16px; }
  .cards [role="listitem"] { height: 246px; padding-bottom: 16px; }
  .cards button { flex-direction: column; align-items: stretch; gap: 8px; border: 1px solid var(--border); border-radius: 14px; background: var(--surface); padding: 0 0 12px; overflow: hidden; }
  .cards button:hover { background: var(--hover); }
  .art { flex: 1; min-height: 0; display: grid; place-items: center; background: var(--code-bg); font-size: 14px; }
  .cards .what { flex: none; padding: 0 14px; }
  .cards .state { text-align: left; padding: 0 14px; min-height: 18px; line-height: 18px; }
  @container (max-width: 560px) {
    button { padding: 0 4px; gap: 10px; }
    .list:not(.cards) .unknown { display: none; }
  }
</style>
