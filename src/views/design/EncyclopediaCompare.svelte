<script lang="ts">
  // Two or three records next to each other, and whether the game already has what a proposal needs.
  import Basis from "../../lib/design/Basis.svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import { capital, compare, counterparts, plural, support, type CompareRow, type Support } from "../../lib/design/encyclopedia";
  import { makersOf } from "../../lib/design/trace";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { DesignRecord } from "../../lib/design/types";
  let { studio, record }: { studio: Studio; record: DesignRecord } = $props();

  const suggested = $derived(counterparts(studio, record.id));
  // svelte-ignore state_referenced_locally
  const kept = studio.recall<{ subject: string; ids: string[] } | null>("encyclopedia.compare", null);
  // svelte-ignore state_referenced_locally
  let chosen = $state.raw<string[] | null>(kept?.subject === record.id ? kept.ids : null);
  let only = $state(false);
  let find = $state("");
  const ids = $derived((chosen ?? suggested.slice(0, 1).map(s => s.id)).filter(id => studio.byId.has(id)));
  const columns = $derived([record, ...ids.map(id => studio.byId.get(id)!)]);
  const rows = $derived(compare(studio, columns.map(r => r.id)));
  const shown = $derived(only ? rows.filter(r => r.verdict !== "same") : rows);
  const parts = $derived((["About", "Ingredients", "Links", "Facts"] as const).map(p => [p, shown.filter(r => r.part === p)] as const).filter(([, l]) => l.length));
  const count = (v: CompareRow["verdict"]) => rows.filter(r => r.verdict === v).length;
  const VERDICT = { same: "Same", different: "Different", unknown: "Can't tell" };
  function set(next: string[]) { chosen = next; studio.remember("encyclopedia.compare", { subject: record.id, ids: next }); }
  const matches = $derived.by(() => {
    const want = find.trim().toLocaleLowerCase();
    if (!want) return [];
    const hits: DesignRecord[] = [];
    for (const r of studio.byId.values()) {
      if (r.id !== record.id && !ids.includes(r.id) && r.title.toLocaleLowerCase().includes(want)) hits.push(r);
      if (hits.length === 6) break;
    }
    return hits;
  });
  // A proposed item stands on the recipe that is proposed for it.
  const recipe = $derived(record.kind === "recipe" ? record : studio.byId.get(makersOf(studio, record.id)[0]?.from));
  const needs = $derived(recipe && (record.state === "proposal" || recipe.state === "proposal") ? support(studio, recipe.id) : []);
  const HEADS: [Support["status"], string][] = [["no", "Not supplied yet"], ["unsure", "Not certain"], ["yes", "Already built"]];
  const art = (r: DesignRecord) => studio.snapshot?.media.find(m => r.media?.includes(m.id));
</script>

{#if needs.length}
  <section class="support" aria-label="What the proposal needs">
    <h3>Does the game already support it?</h3>
    <p class="lead">{needs.every(n => n.status === "yes") ? "Everything that " + recipe!.title + " needs is already built, as far as the files say." :
      `Of ${plural(needs.length, "thing")} that ${recipe!.title} needs, ${needs.filter(n => n.status === "yes").length} ${needs.filter(n => n.status === "yes").length === 1 ? "is" : "are"} already built, as far as the files say.`}</p>
    <div class="heads">
      {#each HEADS as [status, title]}
        {@const list = needs.filter(n => n.status === status)}
        {#if list.length}
          <div class={status}><h4>{title}</h4>
            <ul>{#each list as n}<li>{#if n.id}<button class="link" onclick={() => studio.openId(n.id!)}>{n.label}</button>{:else}<strong>{n.label}</strong>{/if}<span class="muted">{n.why}</span></li>{/each}</ul>
          </div>
        {/if}
      {/each}
    </div>
  </section>
{/if}

<section aria-label="Side by side">
  <div class="bar">
    <h3>Side by side</h3>
    {#if ids.length}<label class="only"><input type="checkbox" bind:checked={only} />Hide what is the same</label>{/if}
  </div>
  <div class="pick">
    {#each suggested.filter(s => !ids.includes(s.id)).slice(0, 4) as s (s.id)}
      <button disabled={ids.length > 1} onclick={() => set([...ids, s.id])}><b>Add {studio.title(s.id)}</b><span class="muted">{s.why}</span></button>
    {/each}
    <div class="search">
      <input type="text" placeholder="Add another record" aria-label="Find a record to compare" disabled={ids.length > 1} bind:value={find} />
      {#if matches.length}<ul>{#each matches as r (r.id)}<li><button class="ghost" onclick={() => { set([...ids, r.id]); find = ""; }}>{r.title} <span class="muted">{capital(r.kind)}</span></button></li>{/each}</ul>
      {:else if find.trim()}<p class="muted">No other record has that name.</p>{/if}
    </div>
  </div>
  {#if ids.length > 1}<p class="muted">Three fit side by side. Take one away to add another.</p>{/if}

  {#if ids.length}
    <p class="lead">{plural(count("different"), "difference")}, {count("same")} the same, {count("unknown")} that can't be compared because something isn't known.</p>
    <div class="table" role="table" aria-label="Comparison" style:--n={columns.length}>
      <div class="line head" role="row">
        <span role="columnheader" class="label"><span class="hide">What</span></span>
        {#each columns as r, i (r.id)}
          {@const m = art(r)}
          <div role="columnheader">
            {#if columns.some(c => art(c))}<div class="art">{#if m}<Picture {studio} media={m} />{:else}<span class="muted">No picture yet</span>{/if}</div>{/if}
            <button class="link" onclick={() => studio.openId(r.id)}>{r.title}</button>
            <Basis state={r.state} />
            {#if i}<button class="ghost remove" aria-label={`Take ${r.title} away`} onclick={() => set(ids.filter(x => x !== r.id))}>Take away</button>{/if}
          </div>
        {/each}
        <span role="columnheader" class="verdict"><span class="hide">Result</span></span>
      </div>
      {#each parts as [part, list] (part)}
        <div role="rowgroup">
        {#if part !== "About"}<div role="row" class="part"><span role="rowheader">{part === "Links" ? "Where it leads" : part}</span></div>{/if}
        {#each list as row (row.label)}
          <div class="line {row.verdict}" role="row">
            <span role="rowheader" class="label">{row.label}</span>
            {#each row.cells as c}<span role="cell" class:unknown={!c.known}>{c.text}</span>{/each}
            <span role="cell" class="verdict">{VERDICT[row.verdict]}{#if row.note}<small>{row.note}</small>{/if}</span>
          </div>
        {/each}
        </div>
      {/each}
    </div>
    <p class="muted">Quality weight is how much an ingredient counts towards the quality of the result. It isn't how heavy the item is.</p>
  {:else}<p class="muted">Choose a record to compare with {record.title}.</p>{/if}
</section>

<style>
  section + section { margin-top: 36px; }
  h3 { font-size: 18px; margin: 0 0 6px; }
  h4 { font-size: 14px; font-weight: 600; color: var(--muted); margin: 0 0 4px; }
  p { font-size: 15px; line-height: 1.55; }
  .lead { font-size: 16px; margin: 4px 0 16px; }
  .support { padding: 20px 22px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); }
  .heads { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(230px, 100%), 1fr)); gap: 20px 32px; }
  .heads > div { border-top: 3px solid var(--ok); padding-top: 10px; }
  .heads > .unsure { border-top: 3px dashed var(--warn); }
  .heads > .no { border-top: 3px double var(--bad); }
  .heads ul, .search ul { list-style: none; margin: 0; padding: 0; }
  .heads li { padding: 7px 0; font-size: 15px; }
  .heads li span { display: block; font-size: 14px; line-height: 1.45; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 24px; }
  .bar h3 { margin: 0 auto 0 0; }
  .only { display: flex; gap: 8px; align-items: center; font-size: 15px; }
  .pick { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(230px, 100%), 1fr)); gap: 10px; margin: 14px 0; align-items: start; }
  .pick > button { display: grid; gap: 2px; text-align: left; padding: 10px 14px; border-radius: 12px; background: var(--surface); white-space: normal; }
  .pick .muted { font-size: 14px; font-weight: 400; }
  .search input { width: 100%; min-height: 42px; border-radius: 12px; font-size: 15px; }
  .search li button { width: 100%; text-align: left; }
  .line { display: grid; grid-template-columns: minmax(110px, 0.7fr) repeat(var(--n), minmax(0, 1fr)) 100px; gap: 4px 18px; padding: 11px 10px; border-bottom: 1px solid var(--border); font-size: 15px; line-height: 1.45; }
  .part { margin: 24px 10px 4px; font-size: 14px; font-weight: 600; color: var(--muted); }
  .label, .verdict { color: var(--muted); font-size: 14px; }
  .different { background: color-mix(in srgb, var(--accent) 8%, transparent); box-shadow: inset 3px 0 var(--accent); }
  .different .verdict { color: var(--text); font-weight: 600; }
  .unknown:not(.line) { color: var(--muted); font-style: italic; }
  .verdict small { display: block; font-weight: 400; font-size: 13px; }
  .line > * { min-width: 0; overflow-wrap: anywhere; }
  .head { align-items: start; border-bottom-width: 2px; }
  .art { height: 120px; border-radius: 12px; overflow: hidden; margin-bottom: 8px; background: var(--code-bg); display: grid; place-items: center; font-size: 14px; }
  .link { border: none; background: none; padding: 0; font-weight: 600; font-size: 16px; text-align: left; white-space: normal; text-decoration: underline; text-decoration-color: var(--border); text-underline-offset: 4px; }
  .link:hover { background: none; text-decoration-color: var(--accent); }
  .remove { font-size: 13px; padding: 2px 6px; color: var(--muted); }
  .hide { position: absolute; clip-path: inset(50%); width: 1px; height: 1px; overflow: hidden; }
  @container (max-width: 700px) {
    .line { grid-template-columns: repeat(var(--n), minmax(0, 1fr)); gap: 4px 12px; }
    .line .label { grid-column: 1 / -1; }
    .line .verdict { grid-column: 1 / -1; }
    .head .label, .head .verdict { display: none; }
    .art { height: 84px; }
    .support { padding: 16px; }
  }
</style>
