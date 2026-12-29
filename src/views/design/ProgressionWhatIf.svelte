<script lang="ts">
  // A sandbox for quality. The files state the best quality of a rank and the weights of a recipe, but not how
  // the game grades a piece. So everything calculated here is a forecast and shows its formula.
  import Basis from "../../lib/design/Basis.svelte";
  import type { DesignRecord, RankRow } from "../../lib/design/types";
  import { gradeForecast, stockQuality, type Ingredient } from "../../lib/design/progression";

  let { record, parts, row, compare }: { record: DesignRecord; parts: Ingredient[]; row: RankRow | null; compare: RankRow | null } = $props();
  // The parent mounts this anew for each recipe.
  // svelte-ignore state_referenced_locally
  let values = $state(parts.map(p => ({ weight: p.weight ?? null as number | null, quality: 50 })));
  let work = $state(50);
  let share = $state(50);
  const ready = $derived(values.every(v => typeof v.weight === "number" && v.weight >= 0));
  const stock = $derived(ready ? stockQuality(values.map(v => ({ weight: v.weight!, quality: v.quality }))) : null);
  const changed = $derived(values.some((v, i) => v.weight !== (parts[i].weight ?? null)));
  const n = (v: number) => String(Math.round(v * 10) / 10);
  const rows = $derived([row, compare].filter((r): r is RankRow => !!r && Number.isFinite(r.cap)));
</script>

<section aria-labelledby="what-if">
  <h2 id="what-if">Try the quality of {record.title}</h2>
  <p class="muted">Set how good each material is. Nothing here changes the recipe.</p>
  <div class="inputs">
    {#each parts as p, i}
      <div class="input">
        <span class="name">{p.name}</span>
        <label>Quality <input type="range" min="0" max="100" bind:value={values[i].quality} aria-label="Quality of {p.name}" /><output>{values[i].quality}</output></label>
        <label>Weight <input type="number" min="0" step="0.5" bind:value={values[i].weight} aria-label="Quality weight of {p.name}" placeholder="?" /></label>
        {#if p.weight === undefined}<span class="muted small">No weight is stated.</span>{:else if values[i].weight !== p.weight}<span class="muted small">Stated: {p.weight}</span>{/if}
      </div>
    {/each}
  </div>
  {#if changed}<button class="ghost" onclick={() => values.forEach((v, i) => (v.weight = parts[i].weight ?? null))}>Use the stated weights again</button>{/if}
  <div class="results">
    <div>
      <span class="muted">Quality of the materials</span>
      <strong>{stock === null ? "Unknown" : n(stock)}</strong>
      <Basis basis="forecast" />
      <p class="muted small">{stock === null ? "Give every material a weight, and at least one above 0." : "Each quality × its weight, added up, divided by all weights. Amounts are left out, as the files don't say that they count."}</p>
    </div>
    <div>
      <span class="muted">Best this rank can reach</span>
      <strong>{rows.length ? rows.map(r => r.cap).join(" and ") : "Unknown"}</strong>
      <p class="muted small">{rows.length ? `From the files, for rank ${rows.map(r => r.rank).join(" and ")}. A limit, not a prediction.` : "The files have no rank values."}</p>
    </div>
    <div>
      <span class="muted">Finished piece</span>
      <strong>Unknown</strong>
      <p class="muted small">The files don't say how materials and work combine into the final quality.</p>
    </div>
  </div>
  <details>
    <summary>Make a guess with your own formula</summary>
    <div class="guess">
      <label>Quality of the work <input type="range" min="0" max="100" bind:value={work} /><output>{work}</output></label>
      <label>Part of the materials <input type="range" min="0" max="100" step="5" bind:value={share} /><output>{share}%</output></label>
      {#if stock !== null && rows.length}
        {#each rows as r}
          {@const g = gradeForecast(r.cap, stock, work, share)}
          <p><strong class="big">{n(g.value)}</strong> at rank {r.rank} <Basis basis="forecast" />{#if g.capped}<br />Without the limit of this rank it would be {n(g.mixed)}. Better materials don't help here, a higher rank does.{/if}</p>
        {/each}
        <p class="muted small">Formula: materials × {share}% + work × {100 - share}%, never above the best of the rank. Council made this formula up, and 50% is only a place to start. The game may work differently.</p>
      {:else}<p class="muted">This needs {[stock === null && "a weight for every material", !rows.length && "rank values in the files"].filter(Boolean).join(" and ")}.</p>{/if}
    </div>
  </details>
</section>

<style>
  section { font-size: 14.5px; margin-top: 40px; }
  h2 { font-size: 19px; margin: 0 0 4px; overflow-wrap: anywhere; }
  .inputs { display: grid; gap: 4px; margin: 14px 0; }
  .input { display: flex; align-items: center; flex-wrap: wrap; gap: 6px 22px; padding: 8px 0; border-bottom: 1px solid var(--border); }
  .name { flex: 1 1 170px; font-weight: 600; }
  label { display: flex; align-items: center; gap: 10px; }
  input[type="range"] { width: 170px; accent-color: var(--accent); min-height: 24px; }
  input[type="number"] { width: 72px; }
  output { min-width: 2.6em; font-variant-numeric: tabular-nums; }
  .results { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 210px), 1fr)); gap: 20px 28px; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 18px 20px; margin-top: 14px; }
  .results strong { display: block; font-size: 26px; font-weight: 600; line-height: 1.4; }
  p { margin: 6px 0; }
  details { margin-top: 14px; }
  summary { cursor: pointer; color: var(--accent); width: fit-content; }
  .guess { display: grid; gap: 10px; padding: 14px 0; }
  .guess label { flex-wrap: wrap; }
  .big { font-size: 24px; }
</style>
