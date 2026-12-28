<script lang="ts" module>
  export interface GraphNode { id: string; title: string; note?: string; column: number; row?: number; tone?: "main" | "plain" | "faint" | "done" }
  export interface GraphLink { from: string; to: string; label?: string; dashed?: boolean; tone?: "main" | "plain" }
</script>
<script lang="ts">
  // Boxes in columns with lines between them. Every box is a button, in reading order, so the keyboard and a
  // screen reader get the same graph. Callers also offer a list, as the lines themselves are only visual.
  let { nodes, links, selected = null, label, onselect, width = 176, gap = 74 }: {
    nodes: GraphNode[]; links: GraphLink[]; selected?: string | null; label: string; onselect?: (id: string) => void; width?: number; gap?: number;
  } = $props();
  const HEIGHT = 58, SPACE = 18;
  const placed = $derived.by(() => {
    const next = new Map<number, number>();
    const at = new Map<string, { x: number; y: number }>();
    for (const n of nodes) {
      const row = n.row ?? next.get(n.column) ?? 0;
      next.set(n.column, Math.max(next.get(n.column) ?? 0, row + 1));
      at.set(n.id, { x: n.column * (width + gap), y: row * (HEIGHT + SPACE) });
    }
    return at;
  });
  const size = $derived([...placed.values()].reduce((s, p) => ({ w: Math.max(s.w, p.x + width), h: Math.max(s.h, p.y + HEIGHT) }), { w: 0, h: 0 }));
  const lines = $derived(links.flatMap((l, i) => {
    const a = placed.get(l.from), b = placed.get(l.to);
    if (!a || !b) return [];
    const same = links.slice(0, i).filter(o => o.from === l.from && o.to === l.to).length * 14;
    const x1 = a.x + width, y1 = a.y + HEIGHT / 2 + same, x2 = b.x, y2 = b.y + HEIGHT / 2 + same, bend = Math.max(30, Math.abs(x2 - x1) / 2);
    return [{ ...l, d: `M${x1} ${y1} C${x1 + bend} ${y1} ${x2 - bend} ${y2} ${x2} ${y2}`, mx: (x1 + x2) / 2, my: (y1 + y2) / 2 - 5 }];
  }));
</script>

<div class="scroll" role="group" aria-label={label}>
  <div class="canvas" style:width="{size.w}px" style:height="{size.h}px">
    <svg width={size.w} height={size.h} aria-hidden="true">
      {#each lines as l}
        <path d={l.d} class:main={l.tone === "main" || l.from === selected || l.to === selected} class:dashed={l.dashed} />
        {#if l.label}<text x={l.mx} y={l.my} text-anchor="middle">{l.label}</text>{/if}
      {/each}
    </svg>
    {#each nodes as n (n.id)}
      {@const p = placed.get(n.id)!}
      <button class={n.tone ?? "plain"} aria-current={selected === n.id ? "true" : undefined} title={n.note ? `${n.title}, ${n.note}` : n.title}
        style:left="{p.x}px" style:top="{p.y}px" style:width="{width}px" style:height="{HEIGHT}px" onclick={() => onselect?.(n.id)}>
        <span class="t">{n.title}</span>{#if n.note}<span class="n">{n.note}</span>{/if}
      </button>
    {/each}
  </div>
</div>

<style>
  .scroll { overflow: auto; padding: 12px; }
  .canvas { position: relative; }
  svg { position: absolute; inset: 0; overflow: visible; }
  path { fill: none; stroke: var(--muted); opacity: 0.45; stroke-width: 1.5; }
  path.main { stroke: var(--accent); opacity: 1; stroke-width: 2.2; }
  path.dashed { stroke-dasharray: 5 5; }
  text { font-size: 11px; fill: var(--muted); paint-order: stroke; stroke: var(--bg); stroke-width: 4px; }
  button { position: absolute; display: flex; flex-direction: column; justify-content: center; text-align: left; padding: 6px 12px; border-radius: 12px; background: var(--surface); overflow: hidden; }
  button.main { border-color: var(--accent); }
  button.faint { opacity: 0.7; border-style: dashed; }
  button.done { background: var(--selected); }
  button[aria-current] { outline: 2px solid var(--accent); outline-offset: 1px; background: var(--selected); }
  .t, .n { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .t { font-weight: 600; }
  .n { font-size: 12px; color: var(--muted); }
</style>
