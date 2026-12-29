<script lang="ts">
  import { buildIndex, capital, facet, missingGroups, NO_FILTERS, plural, search, STATES, UNSTATED, type Facet, type Filters } from "../../lib/design/encyclopedia";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { EvidenceState } from "../../lib/design/types";
  import EncyclopediaList from "./EncyclopediaList.svelte";
  let { studio }: { studio: Studio } = $props();

  // svelte-ignore state_referenced_locally
  let filters = $state<Filters>({ ...NO_FILTERS, ...studio.recall<Partial<Filters>>("encyclopedia.filters", {}) });
  // svelte-ignore state_referenced_locally
  let cards = $state(studio.recall("encyclopedia.cards", false));
  // svelte-ignore state_referenced_locally
  let open = $state(studio.recall("encyclopedia.more", false));
  let allGaps = $state(false);
  $effect(() => studio.remember("encyclopedia.filters", filters));
  $effect(() => studio.remember("encyclopedia.cards", cards));
  $effect(() => studio.remember("encyclopedia.more", open));

  const index = $derived(buildIndex(studio, studio.snapshot?.records ?? []));
  const rows = $derived(search(index, filters));
  // The missing facts of what the other filters leave, so that choosing one never empties the choice.
  const groups = $derived(filters.missing === "with" ? missingGroups(search(index, { ...filters, gap: "" })) : []);
  const unknown = $derived(index.reduce((n, r) => n + +(r.missing.length > 0), 0));
  const MORE: [Facet, string][] = [["profession", "Profession"], ["station", "Station"], ["tool", "Tool"], ["minigame", "Minigame"], ["state", "State"]];
  const facets = $derived(MORE.map(([key, name]) => ({ key, name, values: facet(index, key) })).filter(f => f.values.length));
  const kinds = $derived(facet(index, "kind"));
  const ranked = $derived(index.some(r => r.record.rank !== undefined));
  const named = (key: Facet, value: string) => key === "state" ? value === UNSTATED ? "Not stated" : STATES[value as EvidenceState] ?? value : key === "kind" ? capital(value) : value;
  const hidden = $derived(MORE.filter(([k]) => filters[k]).length + +(filters.from !== null || filters.to !== null) + +filters.pictured + +(filters.missing === "without"));
  const filtered = $derived(hidden > 0 || !!filters.text || !!filters.kind || !!filters.gap);
  const clear = () => { filters = { ...NO_FILTERS, sort: filters.sort, missing: filters.missing === "with" ? "with" : "" }; };
  const show = (missing: Filters["missing"]) => { filters.missing = missing; filters.gap = ""; };
</script>

<div class="top">
  <h2>Encyclopedia</h2>
  <div class="switch" role="group" aria-label="What to browse">
    <button aria-pressed={filters.missing !== "with"} onclick={() => show("")}>Everything</button>
    <button aria-pressed={filters.missing === "with"} onclick={() => show("with")}>Missing evidence</button>
  </div>
</div>

<div class="find">
  <input type="text" inputmode="search" placeholder="Search names, ingredients, places and facts" aria-label="Search the encyclopedia" bind:value={filters.text} />
  <select aria-label="Kind" bind:value={filters.kind}>
    <option value="">All kinds</option>
    {#each kinds as [value, n]}<option {value}>{capital(value)} ({n})</option>{/each}
  </select>
  <select aria-label="Sort" bind:value={filters.sort}>
    <option value="title">By name</option><option value="kind">By kind</option><option value="rank">By rank</option><option value="missing">Most missing first</option>
  </select>
  <button aria-expanded={open} aria-controls="encyclopedia-more" onclick={() => (open = !open)}>More filters{hidden ? ` (${hidden})` : ""}</button>
</div>

{#if open}
  <div class="more" id="encyclopedia-more">
    {#each facets as f (f.key)}
      <label>{f.name}<select bind:value={filters[f.key]}><option value="">Any</option>{#each f.values as [value, n]}<option {value}>{named(f.key, value)} ({n})</option>{/each}</select></label>
    {/each}
    {#if ranked}
      <label>Lowest rank<input type="number" min="0" bind:value={filters.from} /></label>
      <label>Highest rank<input type="number" min="0" bind:value={filters.to} /></label>
    {/if}
    {#if filters.missing !== "with"}<label class="check"><input type="checkbox" checked={filters.missing === "without"} onchange={e => show(e.currentTarget.checked ? "without" : "")} />Nothing missing</label>{/if}
    <label class="check"><input type="checkbox" bind:checked={filters.pictured} />Has a picture</label>
  </div>
{/if}

{#if filters.missing === "with"}
  <section class="gaps" aria-label="What is missing">
    <p>{plural(unknown, "record")} of {index.length.toLocaleString("en")} {unknown === 1 ? "leaves" : "leave"} something open. Choose what you want to find out.</p>
    <div>
      {#each allGaps ? groups : groups.slice(0, 8) as [name, n] (name)}
        <button aria-pressed={filters.gap === name} onclick={() => (filters.gap = filters.gap === name ? "" : name)}><span>{name}</span><b>{n}</b></button>
      {/each}
    </div>
    {#if groups.length > 8}<button class="ghost" onclick={() => (allGaps = !allGaps)}>{allGaps ? "Show fewer" : `Show ${groups.length - 8} more`}</button>{/if}
  </section>
{/if}

<div class="count">
  <span aria-live="polite">{plural(rows.length, "record")}{rows.length < index.length ? ` of ${index.length.toLocaleString("en")}` : ""}</span>
  {#if filtered}<button class="ghost" onclick={clear}>Clear filters</button>{/if}
  <div class="switch" role="group" aria-label="Show as">
    <button aria-pressed={!cards} onclick={() => (cards = false)}>List</button><button aria-pressed={cards} onclick={() => (cards = true)}>Pictures</button>
  </div>
</div>

{#if rows.length}
  <EncyclopediaList {studio} {rows} {cards} missing={filters.missing === "with"} />
{:else}
  <p class="none">Nothing matches. {filters.text ? `No record mentions “${filters.text}” with these filters.` : "Try fewer filters."}</p>
{/if}

<style>
  .top, .find, .count { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  h2 { font-size: 24px; margin: 0 auto 0 0; }
  .top { margin-bottom: 18px; }
  .switch { display: flex; gap: 2px; padding: 3px; border-radius: 12px; background: var(--code-bg); }
  .switch button { border-color: transparent; background: transparent; border-radius: 9px; padding: 5px 14px; }
  .switch button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .find input { flex: 1 1 280px; min-width: 0; font-size: 16px; padding: 10px 14px; border-radius: 12px; }
  .find select { width: auto; }
  .find select, .find button { min-height: 42px; border-radius: 12px; font-size: 15px; }
  .more { display: grid; grid-template-columns: repeat(auto-fill, minmax(150px, 1fr)); gap: 14px; margin-top: 14px; padding: 16px 18px; border: 1px solid var(--border); border-radius: 14px; background: var(--surface); }
  .more label { display: grid; gap: 5px; font-size: 14px; color: var(--muted); }
  .more select, .more input { color: var(--text); width: 100%; min-height: 36px; }
  .more .check { display: flex; align-items: center; gap: 8px; color: var(--text); align-self: end; min-height: 36px; }
  .more .check input { width: auto; min-height: 0; }
  .gaps { margin-top: 18px; }
  .gaps p { font-size: 15px; margin: 0 0 12px; }
  .gaps div { display: grid; grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); gap: 8px; }
  .gaps div button { display: flex; justify-content: space-between; gap: 12px; text-align: left; padding: 10px 14px; border-radius: 12px; background: var(--surface); font-size: 15px; white-space: normal; }
  .gaps div button[aria-pressed="true"] { background: var(--selected); border-color: var(--accent); }
  .gaps b { color: var(--muted); font-weight: 600; }
  .gaps > button { margin-top: 6px; }
  .count { margin: 22px 0 10px; color: var(--muted); font-size: 14px; min-height: 36px; }
  .count .switch { margin-left: auto; color: var(--text); }
  .none { font-size: 16px; padding: 32px 0; }
  @container (max-width: 560px) {
    .find input { flex-basis: 100%; }
    .find select, .find button { flex: 1 1 28%; min-width: 0; padding-left: 8px; padding-right: 8px; }
    .more { grid-template-columns: 1fr 1fr; }
    .gaps div { grid-template-columns: 1fr; }
  }
</style>
