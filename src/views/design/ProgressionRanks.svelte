<script lang="ts">
  // What a rank changes: this rank, the next one and the next milestone side by side, and how the gain shrinks.
  import type { DesignRecord, RankRow } from "../../lib/design/types";
  import { against, gains, milestones, sorted } from "../../lib/design/progression";
  import ProgressionChart from "./ProgressionChart.svelte";

  let { ranks, recipes, names, rank, compare, onrank, oncompare, onselect }: {
    ranks: RankRow[]; recipes: DesignRecord[]; names: string; rank: number; compare: number | null;
    onrank: (rank: number) => void; oncompare: (rank: number | null) => void; onselect: (id: string) => void;
  } = $props();
  const rows = $derived(sorted(ranks));
  const nearest = (r: number) => Math.max(0, rows.filter(x => x.rank <= r).length - 1);
  const i = $derived(nearest(rank));
  const now = $derived(rows[i]);
  const steps = $derived(milestones(ranks, recipes));
  const ahead = $derived(steps.find(m => m.rank > now.rank));
  const reached = $derived(recipes.filter(r => r.rank !== undefined && r.rank <= now.rank).length);
  const row = (r: number) => rows[nearest(r)];
  interface Column { head: string; row: RankRow; note?: string }
  const columns = $derived.by(() => {
    const list: Column[] = [{ head: `Rank ${now.rank}`, row: now, note: "Chosen" }];
    const next = rows[i + 1];
    if (next) list.push({ head: `Rank ${next.rank}`, row: next, note: ahead?.rank === next.rank ? "Next, a milestone" : "Next" });
    if (ahead && ahead.rank !== next?.rank && ahead.rank <= rows.at(-1)!.rank) list.push({ head: `Rank ${ahead.rank}`, row: row(ahead.rank), note: "Next milestone" });
    if (compare !== null) list.push({ head: `Rank ${row(compare).rank}`, row: row(compare), note: "To compare" });
    return list;
  });
  const say = (v: unknown) => v === undefined || v === null || v === "" || Number.isNaN(v) ? "Not stated" : String(v);
  const difference = (v: number, k: "cap" | "bowls" | "batch") => { const d = v - now[k]; return d ? ` (${d > 0 ? "+" : "−"}${Math.abs(d)})` : ""; };
  const MEASURES: { name: string; about: string; show: (r: RankRow) => string }[] = [
    { name: "Title", about: "", show: r => say(r.title) },
    { name: "Best quality", about: "The most a piece can reach, out of 100", show: r => say(r.cap) + difference(r.cap, "cap") },
    { name: "Time", about: "For the same work, against a beginner", show: r => against(r.time, "less", "more") },
    { name: "Effort", about: "How tired you get, against a beginner", show: r => against(r.fatigue, "less", "more") },
    { name: "Steps", about: "How much there is to do, against a beginner", show: r => against(r.steps, "fewer", "more") },
    { name: "Rounds", about: "", show: r => say(r.bowls) + difference(r.bowls, "bowls") },
    { name: "Batch", about: "Pieces at once", show: r => say(r.batch) + difference(r.batch, "batch") },
  ];
  let near = $state<number | null>(null);
  const cap = $derived(gains(ranks, "cap")), time = $derived(gains(ranks, "time"));
  const points = (v: number) => `${Math.abs(Math.round(v * 100))} points`;
  const capLine = $derived(cap ? `The first ${cap.span} ranks add ${Math.round(cap.first)}, the last ${cap.span} add ${Math.round(cap.last)}.` : "Out of 100");
  const timeLine = $derived(time ? `A beginner is 100. The first ${time.span} ranks save ${points(time.first)} of time, the last ${time.span} save ${points(time.last)}.` : "A beginner is 100");
  let table = $state(false);
  let many = $state<Record<number, boolean>>({});
  const current = $derived(steps.filter(m => m.rank <= now.rank).at(-1)?.rank);
</script>

<section aria-labelledby="ranks-title">
  <h2 id="ranks-title">What a rank changes</h2>
  <p class="muted lead">The files have one set of rank values, used here for every profession.</p>
  <div class="slide">
    <label for="rank-slider">Rank <output>{now.rank}</output><span>{now.title}</span></label>
    <input id="rank-slider" type="range" min="0" max={rows.length - 1} step="1" value={i} aria-valuetext="Rank {now.rank}{now.title ? `, ${now.title}` : ''}" oninput={e => onrank(rows[+e.currentTarget.value].rank)} />
    <p class="muted">{recipes.length ? `The minimum rank of ${reached} of ${recipes.length} recipes in ${names} is reached. Tools, stations and materials are still needed.` : "No recipes are chosen."}</p>
  </div>

  <div class="scroll">
    <table class="side">
      <thead><tr><th scope="col"><span class="hidden">Measure</span></th>{#each columns as c}<th scope="col">{c.head}<span>{c.note}</span></th>{/each}</tr></thead>
      <tbody>
        {#each MEASURES as m}
          <tr><th scope="row">{m.name}{#if m.about}<span>{m.about}</span>{/if}</th>
            {#each columns as c, n}<td class:same={n > 0 && m.show(c.row) === m.show(now)}>{m.show(c.row)}</td>{/each}</tr>
        {/each}
      </tbody>
    </table>
  </div>
  {#if !rows[i + 1]}<p class="muted">This is the highest rank in the files.</p>{/if}
  <div class="compare">
    <label for="rank-compare">Compare with rank</label>
    <input id="rank-compare" type="number" min={rows[0].rank} max={rows.at(-1)!.rank} value={compare ?? ""} placeholder="None" onchange={e => { const v = e.currentTarget.valueAsNumber; oncompare(Number.isFinite(v) ? row(v).rank : null); if (Number.isFinite(v)) e.currentTarget.value = String(row(v).rank); }} />
    {#if compare !== null}<button class="ghost" onclick={() => oncompare(null)}>Stop comparing</button>{/if}
  </div>

  <div class="charts">
    <ProgressionChart {rows} title="Best quality" caption={capLine} unit="" rank={now.rank} bind:near onpick={onrank} series={[{ label: "best quality", color: "var(--accent)", value: r => r.cap }]} />
    <ProgressionChart {rows} title="Time and effort" caption={timeLine} unit="%" rank={now.rank} bind:near onpick={onrank} series={[
      { label: "time", color: "color-mix(in srgb, var(--syn-title) 90%, var(--surface))", value: r => r.time * 100 },
      { label: "effort", color: "color-mix(in srgb, var(--syn-number) 90%, var(--surface))", value: r => r.fatigue * 100 }]} />
  </div>
  <details ontoggle={e => (table = e.currentTarget.open)}>
    <summary>Show every rank as a table</summary>
    {#if table}
      <div class="scroll all"><table>
        <thead><tr>{#each ["Rank", "Title", "Best quality", "Time", "Effort", "Steps", "Rounds", "Batch"] as h}<th scope="col">{h}</th>{/each}</tr></thead>
        <tbody>{#each rows as r}<tr class:here={r === now}><th scope="row">{r.rank}</th><td>{say(r.title)}</td><td>{say(r.cap)}</td>{#each [r.time, r.fatigue, r.steps] as v}<td>{Number.isFinite(v) ? Math.round(v * 100) + "%" : "Not stated"}</td>{/each}<td>{say(r.bowls)}</td><td>{say(r.batch)}</td></tr>{/each}</tbody>
      </table></div>
    {/if}
  </details>

  <h2>Milestones</h2>
  <ol>
    {#each steps as m (m.rank)}
      {@const open = many[m.rank]}
      <li class:reached={m.rank <= now.rank} aria-current={m.rank === current ? "step" : undefined}>
        <button class="rank" aria-label="Go to rank {m.rank}" onclick={() => onrank(m.rank)}>{m.rank}</button>
        <div>
          {#if m.changes.length}<p><strong>{m.changes.join(". ")}</strong></p>{/if}
          {#if m.recipes.length}<p>{m.recipes.length === 1 ? "Recipe" : `${m.recipes.length} recipes`}: {#each open ? m.recipes : m.recipes.slice(0, 5) as r, n (r.id)}{n ? ", " : ""}<button class="link" onclick={() => onselect(r.id)}>{r.title}</button>{/each}{#if m.recipes.length > 5}{open ? " " : ", "}<button class="link more" onclick={() => (many = { ...many, [m.rank]: !open })}>{open ? "Show fewer" : `${m.recipes.length - 5} more`}</button>{/if}</p>{/if}
        </div>
      </li>
    {/each}
  </ol>
</section>

<style>
  section { font-size: 14.5px; }
  h2 { font-size: 19px; margin: 40px 0 4px; }
  .lead { margin: 0 0 18px; }
  .slide label { display: flex; align-items: baseline; gap: 10px; }
  output { font-size: 30px; font-weight: 600; line-height: 1; min-width: 1.9em; }
  .slide label span { font-size: 16px; }
  input[type="range"] { width: 100%; margin: 14px 0 6px; accent-color: var(--accent); min-height: 24px; }
  .slide p { margin: 0 0 20px; }
  .scroll { overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; }
  th, td { text-align: left; padding: 10px 18px 10px 0; vertical-align: top; border-bottom: 1px solid var(--border); font-weight: 400; }
  thead th { font-weight: 600; font-size: 15px; }
  .side th span { display: block; color: var(--muted); font-size: 13px; font-weight: 400; }
  .side tbody th { min-width: 130px; }
  @container progression (max-width: 480px) { .side th, .side td { padding-right: 12px; } .side tbody th { min-width: 104px; } }
  .side td:nth-child(2) { font-weight: 600; }
  td.same { color: var(--muted); }
  .hidden { position: absolute; clip-path: inset(50%); width: 1px; height: 1px; overflow: hidden; }
  .compare { display: flex; align-items: center; gap: 10px; margin: 16px 0 32px; flex-wrap: wrap; }
  .compare input { width: 90px; }
  .charts { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 330px), 1fr)); gap: 28px 32px; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 18px 20px; }
  details { margin-top: 14px; }
  summary { cursor: pointer; color: var(--accent); width: fit-content; }
  .all { max-height: 420px; overflow: auto; margin-top: 10px; }
  .all thead th { position: sticky; top: 0; background: var(--bg); }
  .all td, .all th { padding: 6px 16px 6px 0; font-variant-numeric: tabular-nums; }
  .here { background: var(--selected); }
  ol { list-style: none; margin: 14px 0 0; padding: 0; }
  li { display: grid; grid-template-columns: 52px minmax(0, 1fr); gap: 16px; padding-bottom: 18px; position: relative; }
  li:not(:last-child)::before { content: ""; position: absolute; left: 26px; top: 34px; bottom: 0; width: 1px; background: var(--border); }
  li p { margin: 5px 0; }
  .rank { height: 34px; border-radius: 12px; padding: 0; font-variant-numeric: tabular-nums; }
  .reached .rank { background: var(--selected); }
  [aria-current] .rank { background: var(--accent); color: var(--accent-text); border-color: var(--accent); }
  .link { border: none; background: none; padding: 0; text-align: left; text-decoration: underline; text-decoration-color: var(--border); text-underline-offset: 3px; border-radius: 3px; }
  .more { color: var(--accent); }
</style>
