<script lang="ts">
  // One recipe: what its rank opens, and everything else that somebody needs to make it.
  import Basis from "../../lib/design/Basis.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import { ingredients, isNone, otherProfessions, type Chain, type Index } from "../../lib/design/progression";

  let { studio, ix, id, up, down, professions, onselect, onadd, onclose }: {
    studio: Studio; ix: Index; id: string; up: Chain; down: Chain; professions: string[];
    onselect: (id: string) => void; onadd: (profession: string) => void; onclose: () => void;
  } = $props();
  const r = $derived(ix.records.get(id)!);
  const own = $derived(ix.professionOf.get(id) ?? "");
  const parts = $derived(ingredients(ix, id));
  // Said once if it is true of every ingredient.
  const byName = $derived(parts.length > 1 && parts.every(p => p.basis === "name"));
  const others = $derived(otherProfessions(ix, id, up));
  const makes = $derived(ix.outputs.get(id) ?? []);
  const known = $derived(ix.direct.get(id) ?? []);
  const conditions = $derived(ix.conditions.get(id) ?? []);
  const next = $derived([...down.steps].filter(([, s]) => s === 1).map(([n]) => n));
  const stated = (v: string | undefined, none: string) => !v ? "Not stated" : isNone(v) ? none : v;
  const percent = (v: number) => `${Math.round(v * 100)}%`;
  let allNext = $state(false);
  $effect(() => { void id; allNext = false; });
  const title = (record: string) => ix.records.get(record)?.title ?? record;
</script>

{#snippet jump(record: string)}<button class="link" onclick={() => onselect(record)}>{title(record)}</button>{/snippet}

<article aria-label="Chosen recipe">
  <header>
    <div><h3>{r.title}</h3><Basis state={r.state} source={r.source} /></div>
    <button class="ghost" onclick={onclose} aria-label="Close {r.title}">Close</button>
  </header>
  {#if r.summary}<p>{r.summary}</p>{/if}
  <dl>
    <dt>Unlock rank</dt><dd>{own || "Profession not stated"}, {r.rank === undefined ? "rank not stated" : `rank ${r.rank}`}</dd>
    <dt>Tool</dt><dd>{stated(r.tool, "None needed")}</dd>
    <dt>Station</dt><dd>{stated(r.station, "None needed")}</dd>
    {#if r.minigame && !isNone(r.minigame)}<dt>Minigame</dt><dd>{r.minigame}</dd>{/if}
    <dt>Makes</dt><dd>{r.yield === undefined ? "Amount not stated" : r.yield}{#each makes as m}{' × '}{title(m.id)} <Basis basis={m.basis} />{:else}{#if r.yield !== undefined}, item not stated{/if}{/each}</dd>
  </dl>

  <h4>What else it takes</h4>
  <p class="muted">{r.rank === undefined ? "No minimum rank is stated." : `Rank ${r.rank} is only the minimum.`} Whoever makes this also needs {parts.length ? "all of these" : "the tool and station above"}.{#if byName}{" "}Ingredients and recipes are matched by name only, which isn't confirmed.{/if}</p>
  {#if parts.length}
    <ul class="parts">
      {#each parts as p}
        <li>
          <div class="part"><strong>{p.count === undefined ? "" : `${p.count} × `}{p.name}</strong>{#if !byName}<Basis basis={p.basis} />{/if}</div>
          <div class="from">
            {#if p.makers.length}
              {p.makers.length > 1 ? "Any one of: " : "From "}
              {#each p.makers.slice(0, 4) as m, i}{i ? ", " : ""}{@render jump(m.from)}{#if ix.professionOf.get(m.from) !== own}<span>{" "}({ix.professionOf.get(m.from) || "no profession"}, rank {ix.records.get(m.from)?.rank ?? "not stated"})</span>{/if}{#if m.basis !== "source" && m.basis !== p.basis}{" "}<Basis basis={m.basis} />{/if}{/each}{#if p.makers.length > 4}, and {p.makers.length - 4} more ways{/if}
            {:else if !p.drops.length}{ix.records.get(p.item ?? "")?.location ? `Found at ${ix.records.get(p.item!)!.location}` : "No recipe or source is stated"}{/if}
            {#if p.drops.length}{p.makers.length ? " Also dropped by " : "Dropped by "}{p.drops.slice(0, 4).map(d => title(d.from) + (d.note ? ` (${d.note})` : "")).join(", ")}{#if p.drops.length > 4} and {p.drops.length - 4} more{/if}{/if}
          </div>
        </li>
      {/each}
    </ul>
  {:else}<p class="muted">No ingredients are stated.</p>{/if}
  {#if known.length}<p>Has to be learned first: {#each known as k, i}{i ? ", " : ""}{@render jump(k.id)} <Basis basis={k.basis} />{/each}</p>{/if}
  {#if conditions.length}<p>Also requires: {#each conditions as c, i}{i ? ", " : ""}<button class="link" onclick={() => studio.openId(c.id)}>{title(c.id)}</button> <Basis basis={c.basis} />{/each}</p>{/if}
  {#each r.missing ?? [] as m}<p class="muted">Missing: {m}</p>{/each}

  {#if others.length}
    <h4>Work from other professions</h4>
    <p class="muted">Along the whole way, from raw material to this. Another player can do it, or the parts can be bought. If there are several ways to a part, not every line is needed.</p>
    <ul class="others">
      {#each others as o}
        <li><strong>{o.name || "No profession stated"}</strong>
          {#if o.name && !professions.includes(o.name)}<button class="link small" onclick={() => onadd(o.name)}>Show in the tree</button>{/if}
          <div class="from">{#each o.recipes.slice(0, 5) as x, i}{i ? ", " : ""}{@render jump(x.id)}{x.rank === undefined ? "" : ` (rank ${x.rank})`}{/each}{#if o.recipes.length > 5} and {o.recipes.length - 5} more{/if}</div></li>
      {/each}
    </ul>
  {/if}

  {#if next.length}
    <h4>Leads to</h4>
    <p>{#each allNext ? next : next.slice(0, 6) as n, i}{i ? ", " : ""}{@render jump(n)}{/each}{#if next.length > 6 && !allNext}, <button class="link" onclick={() => (allNext = true)}>{next.length - 6} more</button>{/if}</p>
  {/if}
  {#if parts.some(p => p.share !== undefined)}
    <h4>Share in the quality of the materials</h4>
    <ul class="shares">
      {#each parts as p}<li><span>{p.name}</span><span class="bar" aria-hidden="true"><i style:width={percent(p.share ?? 0)}></i></span><span class="num">{percent(p.share ?? 0)}</span></li>{/each}
    </ul>
    <p class="muted small"><Basis basis="forecast" /> Each quality weight divided by their sum. The weights come from the recipe; how the game combines them isn't stated.</p>
  {/if}
  <button onclick={() => studio.openId(id)}>Open in the encyclopedia</button>
</article>

<style>
  article { background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 18px 20px 20px; font-size: 14.5px; overflow-wrap: anywhere; }
  header { display: flex; align-items: flex-start; justify-content: space-between; gap: 10px; }
  h3 { font-size: 18px; margin: 0; line-height: 1.3; }
  h4 { font-size: 14.5px; margin: 22px 0 6px; }
  p { margin: 6px 0; }
  dl { display: grid; grid-template-columns: auto 1fr; gap: 6px 16px; margin: 14px 0 0; }
  dt { color: var(--muted); }
  dd { margin: 0; }
  ul { list-style: none; margin: 8px 0 0; padding: 0; display: grid; gap: 12px; }
  .part { display: flex; gap: 8px; align-items: baseline; flex-wrap: wrap; }
  .from { color: var(--muted); font-size: 14px; }
  .link { border: none; background: none; padding: 0; color: var(--accent); text-decoration: underline; text-underline-offset: 3px; text-align: left; border-radius: 3px; }
  .others .small { margin-left: 8px; }
  .shares { gap: 7px; }
  .shares li { display: grid; grid-template-columns: minmax(0, 1fr) 84px 42px; gap: 10px; align-items: center; }
  .bar { height: 8px; border-radius: 4px; background: var(--code-bg); overflow: hidden; }
  .bar i { display: block; height: 100%; background: var(--accent); border-radius: 0 4px 4px 0; }
  .num { text-align: right; font-variant-numeric: tabular-nums; }
  article > button { margin-top: 14px; }
</style>
