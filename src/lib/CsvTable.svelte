<script lang="ts">
  import { compareCells, parseCsv } from "./csv";
  let { text }: { text: string } = $props();

  const rows = $derived(parseCsv(text));
  const head = $derived(rows[0] ?? []);
  let sortCol = $state<number | null>(null);
  let asc = $state(true);
  const body = $derived.by(() => {
    const b = rows.slice(1);
    if (sortCol === null) return b;
    const c = sortCol;
    return [...b].sort((x, y) => (asc ? 1 : -1) * compareCells(x[c] ?? "", y[c] ?? ""));
  });
  function sortBy(i: number) {
    if (sortCol === i) asc = !asc;
    else { sortCol = i; asc = true; }
  }
</script>

<div class="wrap">
  <table>
    <thead>
      <tr>
        {#each head as h, i (i)}
          <th><button class="ghost" onclick={() => sortBy(i)}>{h}{sortCol === i ? (asc ? " ▲" : " ▼") : ""}</button></th>
        {/each}
      </tr>
    </thead>
    <tbody>
      {#each body as r, ri (ri)}
        <tr>{#each head as _, i (i)}<td>{r[i] ?? ""}</td>{/each}</tr>
      {/each}
    </tbody>
  </table>
  <p class="small muted">{body.length} row{body.length === 1 ? "" : "s"}{rows.length >= 5000 ? " (first 5,000 shown)" : ""}. Click a heading to sort.</p>
</div>

<style>
  .wrap { overflow: auto; }
  table { border-collapse: collapse; font-size: 13px; }
  th, td { border: 1px solid var(--border); padding: 3px 8px; text-align: left; white-space: pre-wrap; vertical-align: top; }
  th { background: var(--code-bg); position: sticky; top: 0; }
  th button { border: none; padding: 0; font-weight: 600; background: none; }
</style>
