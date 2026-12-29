<script lang="ts">
  // Lines over rank on one scale from 0 to 100. Pointing or the arrow keys read the values of a rank, a click
  // picks it. The table next to the charts has the same numbers.
  import type { RankRow } from "../../lib/design/types";
  export interface Series { label: string; color: string; value: (r: RankRow) => number }

  let { rows, series, title, caption, unit, rank, near = $bindable(null), onpick }: {
    rows: RankRow[]; series: Series[]; title: string; caption: string; unit: string; rank: number;
    /** The rank being pointed at. Shared, so that all charts show the same one. */ near?: number | null; onpick: (rank: number) => void;
  } = $props();
  const H = 210, L = 34, R = 12, T = 10, B = 26;
  let width = $state(420);
  let plot: HTMLDivElement;
  $effect(() => {
    if (typeof ResizeObserver === "undefined") return;
    const seen = new ResizeObserver(() => { if (plot.clientWidth) width = plot.clientWidth; });
    seen.observe(plot);
    return () => seen.disconnect();
  });
  const low = $derived(rows[0].rank), high = $derived(rows.at(-1)!.rank);
  const x = $derived((r: number) => L + (r - low) / Math.max(1, high - low) * (width - L - R));
  const y = (v: number) => T + (100 - Math.min(100, Math.max(0, v))) / 100 * (H - T - B);
  const closest = (r: number) => rows.reduce((a, b) => Math.abs(b.rank - r) < Math.abs(a.rank - r) ? b : a);
  const paths = $derived(series.map(s => {
    let pen = false;
    return rows.map(r => { const v = s.value(r); if (!Number.isFinite(v)) { pen = false; return ""; } const d = `${pen ? "L" : "M"}${x(r.rank).toFixed(1)} ${y(v).toFixed(1)}`; pen = true; return d; }).join("");
  }));
  const step = $derived((high - low) > 60 ? 25 : (high - low) > 20 ? 10 : 5);
  const ticks = $derived(Array.from({ length: Math.floor((high - low) / step) + 1 }, (_, i) => low + i * step));
  const now = $derived(closest(rank));
  const shown = $derived(near === null ? null : closest(near));
  const say = (r: RankRow) => `Rank ${r.rank}. ` + series.map(s => `${s.label} ${show(s.value(r))}`).join(", ");
  const show = (v: number) => Number.isFinite(v) ? Math.round(v) + unit : "not stated";
  function point(e: PointerEvent) {
    const box = (e.currentTarget as HTMLElement).getBoundingClientRect();
    near = closest(low + (e.clientX - box.left - L) / Math.max(1, box.width - L - R) * (high - low)).rank;
  }
  function keys(e: KeyboardEvent) {
    if (e.key === "Enter" || e.key === " ") { e.preventDefault(); if (shown) onpick(shown.rank); return; }
    const i = rows.indexOf(shown ?? now);
    const to = ({ ArrowRight: i + 1, ArrowUp: i + 1, ArrowLeft: i - 1, ArrowDown: i - 1, PageUp: i + 10, PageDown: i - 10, Home: 0, End: rows.length - 1 } as Record<string, number>)[e.key];
    if (to === undefined) return;
    e.preventDefault();
    near = rows[Math.min(rows.length - 1, Math.max(0, to))].rank;
  }
</script>

<figure>
  <figcaption><strong>{title}</strong><span class="muted">{caption}</span></figcaption>
  {#if series.length > 1}<div class="legend">{#each series as s}<span><i style:background={s.color}></i>{s.label}</span>{/each}</div>{/if}
  <div class="plot" bind:this={plot} role="slider" tabindex="0" aria-label="{title}, by rank" aria-valuemin={low} aria-valuemax={high} aria-valuenow={(shown ?? now).rank} aria-valuetext={say(shown ?? now)}
    onpointermove={point} onpointerleave={() => (near = null)} onpointerdown={point} onclick={() => { if (shown) onpick(shown.rank); }} onkeydown={keys} onblur={() => (near = null)}>
    <svg {width} height={H} aria-hidden="true">
      {#each [0, 25, 50, 75, 100] as v}<line x1={L} x2={width - R} y1={y(v)} y2={y(v)} class="grid" /><text x={L - 8} y={y(v) + 4} text-anchor="end">{v}</text>{/each}
      {#each ticks as t}<text x={x(t)} y={H - 6} text-anchor={t === high ? "end" : "middle"}>{t}</text>{/each}
      <line x1={x(now.rank)} x2={x(now.rank)} y1={T} y2={H - B} class="now" />
      {#if shown}<line x1={x(shown.rank)} x2={x(shown.rank)} y1={T} y2={H - B} class="near" />{/if}
      {#each series as s, i}
        <path d={paths[i]} style:stroke={s.color} />
        {#each shown && shown !== now ? [now, shown] : [now] as r}{#if Number.isFinite(s.value(r))}<circle cx={x(r.rank)} cy={y(s.value(r))} r="4.5" style:fill={s.color} />{/if}{/each}
      {/each}
    </svg>
    {#if shown}
      <div class="tip" class:left={x(shown.rank) > width / 2} style:left="{x(shown.rank)}px">
        <span class="muted">Rank {shown.rank}</span>
        {#each series as s}<span class="line"><i style:background={s.color}></i><strong>{show(s.value(shown))}</strong> {s.label}</span>{/each}
      </div>
    {/if}
  </div>
</figure>

<style>
  figure { margin: 0; min-width: 0; }
  figcaption { display: grid; gap: 2px; }
  .legend { display: flex; gap: 18px; margin-top: 8px; font-size: 13px; }
  .legend i, .line i { display: inline-block; width: 14px; height: 3px; border-radius: 2px; vertical-align: middle; margin-right: 7px; }
  .plot { position: relative; margin-top: 10px; cursor: crosshair; border-radius: 8px; touch-action: pan-y; }
  .plot:focus-visible { outline: 2px solid var(--accent); outline-offset: 3px; }
  svg { display: block; }
  text { font-size: 12px; fill: var(--muted); font-variant-numeric: tabular-nums; }
  .grid { stroke: var(--border); }
  .now { stroke: var(--muted); stroke-width: 1.5; stroke-dasharray: 6 4; }
  .near { stroke: var(--text); }
  path { fill: none; stroke-width: 2; stroke-linejoin: round; stroke-linecap: round; }
  circle { stroke: var(--surface); stroke-width: 2; }
  .tip { position: absolute; top: 14px; margin-left: 12px; display: grid; gap: 3px; padding: 8px 12px; background: var(--bg); border: 1px solid var(--border); border-radius: 10px; font-size: 13px; white-space: nowrap; pointer-events: none; }
  .tip.left { transform: translateX(-100%); margin-left: -12px; }
</style>
