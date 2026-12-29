<script lang="ts">
  // Everything one piece takes, down to what nobody makes.
  import Basis from "../../lib/design/Basis.svelte";
  import { plural } from "../../lib/design/encyclopedia";
  import { AS_IS, rawMaterials, type Raw } from "../../lib/design/trace";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { DesignRecord } from "../../lib/design/types";
  let { studio, record }: { studio: Studio; record: DesignRecord } = $props();

  // svelte-ignore state_referenced_locally
  let picks = $state<Record<string, string>>(studio.recall("encyclopedia.picks", {}));
  let pieces = $state<number | null>(1);
  const quantity = $derived(Math.min(1_000_000, Math.max(1, Math.floor(pieces ?? 1) || 1)));
  const plan = $derived(rawMaterials(studio, record.id, quantity, picks));
  const amount = (a: { count: number; atLeast: boolean }) => a.atLeast ? a.count ? `At least ${a.count.toLocaleString("en")}` : "Not known" : a.count.toLocaleString("en");
  const WHY: Record<Raw["why"], string> = { source: "", loop: "Making it needs itself, so this much has to be there first.", unlinked: "The files have no page for it.", unstated: "Its recipe states no ingredients.", chosen: "Taken as it is, by your choice." };
  const why = (r: Raw) => {
    if (r.why !== "source") return WHY[r.why];
    const drops = (studio.in.get(r.record!) ?? []).filter(e => e.rel === "drops"), place = studio.byId.get(r.record!)?.location;
    return drops.length ? `Dropped by ${drops.slice(0, 3).map(e => studio.title(e.from)).join(", ")}${drops.length > 3 ? " and others" : ""}.` : place ? `Found in ${place}.` : "The files don't say where it comes from.";
  };
  // The open recipe is fixed. Everything below it can be made another way.
  const choices = $derived(plan.choices.filter(c => record.kind !== "recipe" || c.item !== plan.item));
  function choose(item: string, recipe: string) { picks = { ...picks, [item]: recipe }; studio.remember("encyclopedia.picks", picks); }
  const makes = (id: string) => { const r = studio.byId.get(id); return `${r?.title ?? id}${r?.rank !== undefined ? `, rank ${r.rank}` : ""}${r?.state === "proposal" ? " (proposal)" : ""}`; };
</script>

<div class="ask">
  <h3>What it takes in total</h3>
  <label>Pieces of {studio.title(plan.item)} <input type="number" min="1" max="1000000" step="1" bind:value={pieces} /></label>
</div>

{#if plan.raw.length}
  <ul class="raw" aria-label="Raw materials">
    {#each plan.raw as r (r.key)}
      <li>
        <b class:long={r.atLeast}>{amount(r)}</b>
        <span>{#if r.record}<button class="link" onclick={() => studio.openId(r.record!)}>{r.name}</button>{:else}<strong>{r.name}</strong>{/if}<span class="muted">{why(r)}</span></span>
      </li>
    {/each}
  </ul>
{:else}<p class="muted">Its recipes need no materials, as far as the files say.</p>{/if}

{#if choices.length}
  <section aria-label="Different ways to make it">
    <h3>More than one way</h3>
    <p class="muted">Several recipes make these. Council starts with one that is in the game and needs the lowest rank. You can choose another.</p>
    {#each choices as c (c.item)}
      <label class="choice"><span>{studio.title(c.item)}</span>
        <select value={c.chosen ?? AS_IS} onchange={e => choose(c.item, e.currentTarget.value)}>
          {#each c.options as o}<option value={o}>{makes(o)}</option>{/each}
          <option value={AS_IS}>Don't make it, take it as it is</option>
        </select>
      </label>
    {/each}
  </section>
{/if}

{#if plan.steps.length}
  <section aria-label="The work, step by step">
    <h3>The work, first step first</h3>
    <ol>
      {#each [...plan.steps].reverse() as s (s.item)}
        <li>
          <button class="link" onclick={() => studio.openId(s.recipe)}>{studio.title(s.recipe)}</button> <Basis state={studio.byId.get(s.recipe)?.state} />
          <span class="muted">{plural(s.runs, "run")}{s.atLeast ? " or more" : ""}, {s.made.toLocaleString("en")} × {studio.title(s.item)}{s.left ? `. ${s.left.toLocaleString("en")} left over` : ""}.{s.yieldKnown ? "" : " The files don't say how many one run makes. Council counted one."}</span>
        </li>
      {/each}
    </ol>
    <p class="muted">Council calculated this from the recipes in the files. Runs are whole. Failed attempts and waste aren't included.</p>
  </section>
{/if}

<style>
  .ask { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 24px; margin-bottom: 12px; }
  h3 { font-size: 17px; margin: 0 0 6px; }
  .ask h3 { margin: 0 auto 0 0; }
  .ask label { font-size: 15px; display: flex; align-items: center; gap: 10px; }
  .ask input { width: 96px; font-size: 16px; }
  section { margin-top: 32px; }
  p { font-size: 15px; line-height: 1.55; margin: 0 0 8px; max-width: 70ch; }
  .raw { list-style: none; margin: 0; padding: 0; display: grid; grid-template-columns: repeat(auto-fill, minmax(min(270px, 100%), 1fr)); gap: 12px; }
  .raw li { display: flex; align-items: center; gap: 16px; padding: 14px 18px; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; }
  .raw b { font-size: 26px; font-weight: 600; min-width: 1.4em; text-align: center; }
  .raw b.long { font-size: 15px; }
  .raw span { display: block; min-width: 0; }
  .raw .muted, ol .muted { font-size: 14px; line-height: 1.5; }
  .link { border: none; background: none; padding: 0; font-weight: 600; font-size: 15.5px; text-align: left; white-space: normal; text-decoration: underline; text-decoration-color: var(--border); text-underline-offset: 4px; }
  .link:hover { background: none; text-decoration-color: var(--accent); }
  .choice { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 16px; padding: 8px 0; font-size: 15px; }
  .choice span { min-width: 160px; font-weight: 550; }
  .choice select { min-width: 0; max-width: 100%; flex: 0 1 380px; min-height: 38px; }
  ol { margin: 0 0 12px; padding-left: 24px; }
  ol li { padding: 7px 0 7px 6px; }
  ol .muted { display: block; }
</style>
