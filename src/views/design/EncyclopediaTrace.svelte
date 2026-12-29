<script lang="ts">
  // What leads to a record and what it leads to, as a graph or as the same steps in a list.
  import Basis from "../../lib/design/Basis.svelte";
  import Graph from "../../lib/design/Graph.svelte";
  import { capital, plural } from "../../lib/design/encyclopedia";
  import { trace, words } from "../../lib/design/trace";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { DesignRecord } from "../../lib/design/types";
  let { studio, record, short = false, onfull }: { studio: Studio; record: DesignRecord; short?: boolean; onfull?: () => void } = $props();

  // svelte-ignore state_referenced_locally
  let up = $state(short ? 2 : studio.recall("encyclopedia.up", 4));
  // svelte-ignore state_referenced_locally
  let down = $state(short ? 2 : studio.recall("encyclopedia.down", 4));
  let room = $state(1);
  // svelte-ignore state_referenced_locally
  let list = $state<boolean | null>(studio.recall<boolean | null>("encyclopedia.tracelist", null));
  let width = $state(0);
  let box = $state<HTMLElement>();
  // Nobody has chosen yet: a narrow window reads better as a list.
  const asList = $derived(list ?? (width > 0 && width < 560));
  const found = $derived(trace(studio, record.id, { up, down, limit: (short ? 16 : 60) * room, each: (short ? 4 : 10) * room }));
  const at = $derived(new Map(found.nodes.map(n => [n.id, n])));
  const about = (r: DesignRecord) => r.kind === "recipe" && r.profession ? r.profession + (r.rank !== undefined ? `, rank ${r.rank}` : "") : capital(r.kind);
  const nodes = $derived(found.nodes.map(n => {
    const r = studio.byId.get(n.id)!;
    return { id: n.id, title: r.title, column: n.column, row: n.row, note: (r.state === "proposal" ? "Proposal · " : "") + about(r), tone: n.id === record.id ? "main" as const : r.state === "proposal" ? "faint" as const : "plain" as const };
  }));
  const links = $derived(found.links.map(l => ({ from: l.from, to: l.to, dashed: !l.proven, label: l.edge.count && l.edge.count > 1 ? `× ${l.edge.count}` : undefined })));
  // In the list each record says how it is linked to the step before it, seen from the centre.
  const steps = $derived.by(() => (["up", "down"] as const).map(d => ({
    direction: d, title: d === "up" ? "What leads to it" : "What it leads to",
    items: found.nodes.filter(n => n.side === d).sort((a, b) => a.steps - b.steps || a.column - b.column || a.row - b.row).map(n => ({
      n, r: studio.byId.get(n.id)!,
      via: found.links.filter(l => (d === "up" ? l.from : l.to) === n.id && (at.get(d === "up" ? l.to : l.from)!.side !== (d === "up" ? "down" : "up"))).map(l => ({ l, other: d === "up" ? l.to : l.from, words: words(l.edge.rel, d === "up" ? "down" : "up") })),
    })),
  })));
  // As wide as fits, down to what is still readable. Beyond that it scrolls.
  const many = $derived(Math.max(1, ...found.nodes.map(n => n.column + 1)));
  const gap = $derived(width / many < 215 ? 46 : 70);
  const size = $derived(Math.round(Math.min(210, Math.max(146, (width - 44 + gap) / many - gap))));
  const left = $derived(found.more.reduce((n, m) => n + m.count, 0));
  const unproven = $derived(found.links.some(l => !l.proven));
  const circle = $derived(found.links.some(l => l.circle));
  const go = (id: string) => studio.go({ tab: "encyclopedia", subject: id, anchor: "trace" });
  const keep = (key: string, value: unknown) => { if (!short) studio.remember("encyclopedia." + key, value); };

  // Bring the open record into the middle of a wide graph, without moving the page.
  $effect(() => {
    void nodes;
    if (asList || !box) return;
    const middle = box.querySelector<HTMLElement>(".canvas [aria-current]"), scroll = middle?.closest<HTMLElement>(".scroll");
    if (scroll && middle) scroll.scrollLeft = middle.offsetLeft + middle.offsetWidth / 2 - scroll.clientWidth / 2;
  });
</script>

{#snippet depth(name: string, value: number, set: (n: number) => void)}
  <div class="depth" role="group" aria-label={name}>
    <span>{name}</span>
    <button aria-label={`${name}: one step fewer`} disabled={value <= 0} onclick={() => set(value - 1)}>−</button>
    <output>{value}</output>
    <button aria-label={`${name}: one step more`} disabled={value >= 8} onclick={() => set(value + 1)}>+</button>
  </div>
{/snippet}

<div bind:this={box} bind:clientWidth={width}>
  <div class="bar">
    <h3>{short ? "The chain around it" : `Trace of ${record.title}`}</h3>
    {#if !short}
      {@render depth("Steps before", up, n => { up = n; keep("up", n); })}
      {@render depth("Steps after", down, n => { down = n; keep("down", n); })}
    {/if}
    <div class="switch" role="group" aria-label="Show the trace as">
      <button aria-pressed={!asList} onclick={() => { list = false; studio.remember("encyclopedia.tracelist", false); }}>Graph</button>
      <button aria-pressed={asList} onclick={() => { list = true; studio.remember("encyclopedia.tracelist", true); }}>List</button>
    </div>
    {#if short}<button onclick={onfull}>Open the full trace</button>{/if}
  </div>

  {#if found.nodes.length === 1}
    <p class="muted">{up + down === 0 ? "Choose at least one step before or after." : "The files link nothing to this record within these steps."}</p>
  {:else if asList}
    <div class="lists">
      {#each steps as s (s.direction)}
        <section aria-label={s.title}>
          <h4>{s.title}</h4>
          {#if !s.items.length}<p class="muted">Nothing in the files.</p>{/if}
          <ul>
            {#each s.items as { n, r, via } (n.id)}
              <li style:--step={Math.min(n.steps, 5) - 1}>
                <button onclick={() => go(n.id)}>{r.title}</button> <Basis state={r.state === "proposal" ? r.state : undefined} />
                <span class="muted">{about(r)}</span>
                {#each via as v}<span class="muted">{v.words} {studio.title(v.other)}{v.l.edge.count ? `, ${v.l.edge.count} each time` : ""}{v.l.circle ? ", which closes a circle" : ""} <Basis basis={v.l.edge.basis} /></span>{/each}
              </li>
            {/each}
          </ul>
        </section>
      {/each}
    </div>
  {:else}
    <div class="graph"><Graph {nodes} {links} width={size} {gap} selected={record.id} label={`What leads to ${record.title} and what it leads to`} onselect={go} /></div>
  {/if}

  <div class="notes">
    {#if !asList && found.nodes.length > 1}<p>From where it starts, on the left, to where it ends up. Choose a box to put it in the middle.{unproven ? " Dashed lines and boxes are proposals or links nobody has confirmed." : ""}</p>{/if}
    {#if circle}<p>Some steps lead back to an earlier one, so part of this chain is a circle.</p>{/if}
    {#if left}<p>{plural(left, "more record")} not shown: {found.more.slice(0, 3).map(m => `${m.count.toLocaleString("en")} ${m.direction === "up" ? "before" : "after"} ${studio.title(m.id)}`).join(", ")}{found.more.length > 3 ? " and others" : ""}. <button class="ghost" onclick={() => (room *= 2)}>Show more</button></p>{/if}
    {#if found.broken}<p>{plural(found.broken, "link")} {found.broken === 1 ? "names" : "name"} a record that these files don't contain.</p>{/if}
  </div>
</div>

<style>
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 10px 18px; margin-bottom: 12px; }
  h3 { font-size: 17px; margin: 0 auto 0 0; }
  .depth { display: flex; align-items: center; gap: 6px; font-size: 14px; }
  .depth button { min-width: 32px; padding: 3px 0; }
  .depth output { min-width: 1.4em; text-align: center; font-weight: 600; font-size: 15px; }
  .switch { display: flex; gap: 2px; padding: 3px; border-radius: 12px; background: var(--code-bg); }
  .switch button { border-color: transparent; background: transparent; border-radius: 9px; padding: 4px 14px; }
  .switch button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .graph { border: 1px solid var(--border); border-radius: 16px; background: var(--bg); padding: 6px; }
  .notes p, p { font-size: 14px; color: var(--muted); margin: 10px 0 0; line-height: 1.55; }
  .notes button { color: var(--text); text-decoration: underline; padding: 0 4px; }
  .lists { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(300px, 100%), 1fr)); gap: 24px 40px; }
  h4 { font-size: 15px; margin: 0 0 6px; color: var(--muted); }
  ul { list-style: none; margin: 0; padding: 0; }
  li { padding: 9px 0 9px 14px; margin-left: calc(var(--step) * 18px); border-left: 2px solid var(--border); font-size: 14px; line-height: 1.5; }
  li button { border: none; background: none; padding: 0; font-weight: 600; font-size: 15.5px; text-align: left; white-space: normal; }
  li button:hover { background: none; text-decoration: underline; }
  li > .muted { display: block; }
</style>
