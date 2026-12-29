<script lang="ts">
  // Recipes by rank, left to right, with a line from each recipe to what it makes possible. Every recipe is a
  // button. Arrow keys move to the nearest one; the list view says the same without lines.
  import { tick, untrack } from "svelte";
  import { NODE, type Link, type Tree } from "../../lib/design/progression";

  let { tree, links, lit, chosen, label, onselect, onmore, onless }: {
    tree: Tree; links: Link[]; /** The chosen recipe with everything before and after it. */ lit: ReadonlySet<string>;
    chosen: string | null; label: string; onselect: (id: string) => void; onmore: (group: string) => void; onless: (group: string) => void;
  } = $props();
  let box: HTMLDivElement;
  const at = $derived(new Map(tree.nodes.map(n => [n.record.id, n])));
  const lines = $derived(links.flatMap(l => {
    const a = at.get(l.from), b = at.get(l.to);
    if (!a || !b) return [];
    const x1 = a.x + NODE.w, y1 = a.y + NODE.h / 2, y2 = b.y + NODE.h / 2, forward = b.x > a.x;
    const x2 = forward ? b.x : b.x + NODE.w, bend = forward ? Math.min(70, Math.max(20, (x2 - x1) / 2)) : 34;
    // A level line past other columns is bent upwards, or it would seem to lead to the boxes it passes.
    const lift = x2 - x1 > NODE.w && Math.abs(y2 - y1) < NODE.h ? 40 : 0;
    const on = !!chosen && lit.has(l.from) && lit.has(l.to);
    return [{ key: l.from + "\n" + l.to, on, unsure: l.basis !== "source", d: `M${x1} ${y1} C${x1 + bend} ${y1 - lift} ${forward ? x2 - bend : x2 + bend} ${y2 - lift} ${x2} ${y2}` }];
  }).sort((a, b) => +a.on - +b.on));

  // The chosen recipe stays in sight, also when it was chosen somewhere else.
  $effect(() => {
    const id = chosen;
    if (!id) return;
    void tick().then(() => untrack(() => {
      const n = at.get(id);
      if (!n || !box) return;
      if (n.x < box.scrollLeft || n.x + NODE.w > box.scrollLeft + box.clientWidth) box.scrollLeft = Math.max(0, n.x - (box.clientWidth - NODE.w) / 2);
      if (n.y < box.scrollTop + NODE.top || n.y + NODE.h > box.scrollTop + box.clientHeight) box.scrollTop = Math.max(0, n.y - box.clientHeight / 2);
    }));
  });
  function arrows(e: KeyboardEvent) {
    const from = at.get((e.target as HTMLElement).dataset.id ?? "");
    const [dx, dy] = ({ ArrowRight: [1, 0], ArrowLeft: [-1, 0], ArrowDown: [0, 1], ArrowUp: [0, -1] } as Record<string, number[]>)[e.key] ?? [0, 0];
    if (!from || (!dx && !dy)) return;
    e.preventDefault();
    let best: string | undefined, near = Infinity;
    for (const n of tree.nodes) {
      const x = n.x - from.x, y = n.y - from.y;
      if (dx ? x * dx <= 0 : x !== 0 || y * dy <= 0) continue;
      const far = Math.abs(x) * 4 + Math.abs(y);
      if (far < near) { near = far; best = n.record.id; }
    }
    if (best) box.querySelector<HTMLElement>(`[data-id="${CSS.escape(best)}"]`)?.focus();
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="tree" role="group" aria-label={label} bind:this={box} onkeydown={arrows}>
  <div class="canvas" style:width="{tree.width}px" style:height="{tree.height}px">
    <div class="bands" style:height="{NODE.top - 14}px">
      {#each tree.bands as b (b.key)}
        <div class="band" style:left="{b.x}px" style:width="{b.w}px"><span><strong>{b.title}</strong>{#if b.note}<span class="note">{b.note}</span>{/if}</span></div>
      {/each}
    </div>
    <svg width={tree.width} height={tree.height} aria-hidden="true">
      {#each lines as l (l.key)}<path d={l.d} class:on={l.on} class:quiet={!!chosen && !l.on} class:unsure={l.unsure} />{/each}
    </svg>
    {#each tree.groups as g (g.key)}
      <div class="group" style:left="{g.x}px" style:top="{g.y}px" style:width="{NODE.w}px"><span>{g.label}</span>{#if g.count > 1}<span>{g.count}</span>{/if}</div>
    {/each}
    {#each tree.nodes as n (n.record.id)}
      {@const id = n.record.id}
      <button class="node" class:lit={!!chosen && lit.has(id)} class:quiet={!!chosen && !lit.has(id)} class:proposal={n.record.state === "proposal"} data-id={id} title={n.record.title}
        aria-current={chosen === id ? "true" : undefined} aria-label="{n.record.title}, {n.record.rank === undefined ? 'rank not stated' : `rank ${n.record.rank}`}{n.record.state === 'proposal' ? ', proposal' : ''}"
        style:left="{n.x}px" style:top="{n.y}px" style:width="{NODE.w}px" style:height="{NODE.h}px" onclick={() => onselect(id)}>
        <span class="t">{n.record.title}</span>{#if n.record.rank}<span class="r">{n.record.rank}</span>{/if}
      </button>
    {/each}
    {#each tree.groups as g (g.key)}
      {#if g.hidden || g.open}
        <div class="more" style:left="{g.x}px" style:top="{g.moreY}px" style:width="{NODE.w}px">
          {#if g.hidden}<button aria-label="Show more from {g.label}, {g.hidden} hidden" onclick={() => onmore(g.key)}>{g.hidden} more</button>{/if}
          {#if g.open}<button aria-label="Show fewer from {g.label}" onclick={() => onless(g.key)}>Fewer</button>{/if}
        </div>
      {/if}
    {/each}
  </div>
</div>

<style>
  .tree { overflow: auto; max-height: var(--tree-height, min(68vh, 680px)); background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 0 18px 14px; scrollbar-width: thin; }
  .canvas { position: relative; }
  svg { position: absolute; inset: 0; pointer-events: none; }
  path { fill: none; stroke: var(--muted); stroke-width: 1.25; opacity: 0.32; }
  path.quiet { opacity: 0.1; }
  path.on { stroke: var(--accent); stroke-width: 2.2; opacity: 1; }
  path.unsure { stroke-dasharray: 5 4; }
  .bands { position: sticky; top: 0; z-index: 2; background: var(--surface); }
  .band { position: absolute; top: 0; height: 100%; border-bottom: 1px solid var(--border); }
  /* The name stays readable while a wide band is scrolled. */
  .band > span { position: sticky; left: 0; display: inline-flex; flex-direction: column; justify-content: center; height: 100%; line-height: 1.3; padding-right: 8px; white-space: nowrap; }
  .note { font-size: 12.5px; color: var(--muted); }
  .group { position: absolute; display: flex; justify-content: space-between; gap: 8px; padding: 6px 4px 0; font-size: 12.5px; color: var(--muted); }
  .group span:first-child { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .node { position: absolute; display: flex; align-items: center; justify-content: space-between; gap: 8px; text-align: left; padding: 4px 11px; border-radius: 11px; background: var(--bg); }
  .node.quiet { opacity: 0.45; }
  .node.quiet:focus-visible { opacity: 1; }
  .node.proposal { border-style: dashed; border-color: var(--muted); }
  .node.lit { border-color: var(--accent); }
  .node[aria-current] { background: var(--accent); color: var(--accent-text); border-color: var(--accent); }
  .node[aria-current] .r { color: inherit; }
  .t { font-size: 13.5px; line-height: 1.22; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .r { flex: none; font-size: 12.5px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .more { position: absolute; display: flex; gap: 6px; }
  .more button { border: none; background: none; padding: 3px 11px; font-size: 13px; color: var(--accent); text-decoration: underline; text-underline-offset: 3px; }
</style>
