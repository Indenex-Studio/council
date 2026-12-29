<script lang="ts">
  // The results a study states, beside what this simulator calculates from the entered assumptions.
  import { checkedColumns, checkStudy, coin, columnTitle, DEFAULTS, type Assumptions, type Check, type Study } from "../../lib/design/economy";
  let { study, a }: { study: Study; a: Assumptions } = $props();
  const given = $derived(Object.keys(study.assumptions).length), total = Object.keys(DEFAULTS).length;
  const uid = $props.id();
  const PAGE = 24;
  let scenario = $state(""), mix = $state(""), limit = $state(PAGE), ran = $state.raw<{ checks: Check[]; for: Assumptions } | null>(null), describes = $state("");
  const values = (k: string) => [...new Set(study.rows.map(r => String(r[k] ?? "")))].filter(Boolean);
  const names = $derived(values("scenario")), mixes = $derived(values("mix"));
  const open = $derived(names.filter(n => !study.cases.has(n)));
  const rows = $derived(study.rows.filter(r => (!scenario || String(r.scenario) === scenario) && (!mix || String(r.mix) === mix)));
  const columns = $derived(checkedColumns(study.rows).filter(c => ["mint_c", "gross_new_fees_c", "lost_stall_fee_c", "incremental_burn_c", "total_burn_c", "net_c"].includes(c)));
  // An answer belongs to the assumptions it was made with.
  const current = $derived(ran?.for === a ? ran.checks : null);
  const byRow = $derived(new Map(current?.map(c => [c.row, c])));
  const count = (s: Check["status"]) => current?.filter(c => c.status === s).length ?? 0;
  const label = (s: string) => s.replaceAll("_", " ").replace(/^./, c => c.toUpperCase());
  function check() { ran = { checks: checkStudy(study, a, describes || undefined), for: a }; }
</script>

<section aria-labelledby="{uid}-t">
  <h3 id="{uid}-t">Expected results from the files</h3>
  <p>{study.rows.length.toLocaleString("en-US")} rows came with your files. They are that study's calculations, not measurements from the game. {#if given < total}<b>{given ? `The files give ${given} of the ${total} assumptions behind them.` : "The files don't include the assumptions behind them."}</b> Enter {given ? "the rest" : "those"} under “All assumptions”, then check.{/if}</p>
  <div class="tools">
    {#if open.length}<label>My assumptions describe <select bind:value={describes} onchange={() => (ran = null)}><option value="">choose a scenario</option>{#each open as n}<option value={n}>{label(n)}</option>{/each}</select></label>{/if}
    <button class="primary" onclick={check} disabled={!!open.length && !study.cases.size && !describes}>Check the simulator against them</button>
  </div>
  <div aria-live="polite">
    {#if current}
      <p class="answer"><b>{count("match").toLocaleString("en-US")} of {current.length.toLocaleString("en-US")} rows match exactly.</b>
        {#if count("differs")}{count("differs").toLocaleString("en-US")} differ. The entered assumptions are probably not the study's.{/if}
        {#if count("skipped")}{count("skipped").toLocaleString("en-US")} weren't checked: {current.find(c => c.status === "skipped")?.why}{/if}</p>
    {:else if ran}<p class="muted">The assumptions changed since the last check.</p>{/if}
  </div>
  <div class="tools">
    <label>Scenario <select bind:value={scenario} onchange={() => (limit = PAGE)}><option value="">All</option>{#each names as n}<option value={n}>{label(n)}</option>{/each}</select></label>
    {#if mixes.length > 1}<label>Earnings <select bind:value={mix} onchange={() => (limit = PAGE)}><option value="">All</option>{#each mixes as n}<option value={n}>{label(n)}</option>{/each}</select></label>{/if}
  </div>
  <div class="tablebox"><table>
    <thead><tr><th scope="col">Scenario</th><th scope="col" class="num">Logins</th>{#each columns as c}<th scope="col" class="num">{columnTitle(c)}</th>{/each}{#if current}<th scope="col">Check</th>{/if}</tr></thead>
    <tbody>{#each rows.slice(0, limit) as row}{@const c = byRow.get(row)}
      <tr><th scope="row">{label(String(row.scenario ?? ""))}{#if row.mix}<small class="muted">{label(String(row.mix))}</small>{/if}</th><td class="num">{Number(row.logins).toLocaleString("en-US")}</td>
        {#each columns as k}{@const wrong = c?.differences.find(d => d.column === k)}<td class="num">{k in row ? coin(Number(row[k])) : "Missing"}{#if wrong}<small class="wrong">here {coin(wrong.got)}</small>{/if}</td>{/each}
        {#if current}<td title={c?.why}>{c?.status === "match" ? "Matches" : c?.status === "differs" ? "Differs" : "Not checked"}</td>{/if}</tr>{/each}</tbody>
  </table></div>
  {#if rows.length > limit}<button onclick={() => (limit += 60)}>Show more ({(rows.length - limit).toLocaleString("en-US")} left)</button>{/if}
</section>

<style>
  h3 { font-size: 18px; margin: 0 0 8px; }
  p { max-width: 76ch; }
  .tools { display: flex; flex-wrap: wrap; gap: 12px 18px; align-items: center; margin: 14px 0; }
  .tools label { display: flex; align-items: center; gap: 8px; }
  .tools select, .tools button { min-height: 38px; width: auto; max-width: 100%; }
  .answer { background: var(--code-bg); border-radius: 12px; padding: 14px 16px; }
  .tablebox { overflow-x: auto; margin-bottom: 14px; }
  table { border-collapse: collapse; width: 100%; }
  th, td { text-align: left; font-weight: 400; padding: 9px 14px 9px 0; border-bottom: 1px solid var(--border); vertical-align: top; }
  thead th { color: var(--muted); vertical-align: bottom; }
  .num { text-align: right; font-variant-numeric: tabular-nums; }
  small { display: block; font-size: 13px; }
  .wrong { color: var(--bad); }
</style>
