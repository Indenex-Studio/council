<script lang="ts" module>
  import type { Assumptions } from "../../lib/design/economy";
  export interface Choice { id: string; name: string; group: string; a: Assumptions; logins: number }
</script>
<script lang="ts">
  import { FIELDS, simulate, weekly, type Result } from "../../lib/design/economy";
  let { choices, logins, left, right, onpick }: { choices: Choice[]; logins: number; left: string; right: string; onpick: (side: "left" | "right", id: string) => void } = $props();
  const uid = $props.id();
  const run = (id: string) => {
    const c = choices.find(x => x.id === id) ?? choices[0];
    try { return { c, r: simulate(c.a, logins), why: "" }; } catch (e) { return { c, r: null, why: (e as Error).message }; }
  };
  const A = $derived(run(left)), B = $derived(run(right));
  const ROWS: [string, (r: Result) => number, boolean?][] = [
    ["Newly made", r => r.minted], ["Destroyed before the new fees", r => r.destroyedBefore], ["New fees", r => r.newFees], ["Stall fees lost", r => r.stallLost],
    ["Change in coin destroyed", r => r.added, true], ["Destroyed", r => r.destroyed], ["Net change", r => r.net, true], ["Paid between players", r => r.serviceTrade + r.stallTrade], ["Newly set aside", r => r.reserved + r.treasury],
  ];
  const groups = $derived([...new Set(choices.map(c => c.group))]);
  const NAMES: Partial<Record<keyof Assumptions, string>> = { hunts: "Pay for each party hunt", rounding: "Rounding of the stall fee", purchase: "Something a newcomer wants" };
  const value = (a: Assumptions, k: keyof Assumptions) => Array.isArray(a[k]) ? a.hunts.join(", ") : typeof a[k] === "number" ? (Number(a[k]) / (FIELDS.find(f => f.key === k)?.scale ?? 1)).toLocaleString("en-US") : a[k];
  const differs = $derived((Object.keys(A.c.a) as (keyof Assumptions)[]).filter(k => String(A.c.a[k]) !== String(B.c.a[k])));
</script>

<section aria-labelledby="{uid}-t">
  <h3 id="{uid}-t">Compare two scenarios</h3>
  <div class="tablebox"><table>
    <thead><tr><td></td>
      {#each [["left", "First", A], ["right", "Second", B]] as const as [side, word, x]}
        <th scope="col"><select aria-label="{word} scenario" value={x.c.id} onchange={e => onpick(side, e.currentTarget.value)}>
          {#each groups as g}<optgroup label={g}>{#each choices.filter(c => c.group === g) as c (c.id)}<option value={c.id}>{c.name}</option>{/each}</optgroup>{/each}
        </select></th>
      {/each}
      <th scope="col" class="num">Difference</th></tr></thead>
    <tbody>
      {#if A.r && B.r}
        {#each ROWS as [name, get, signed]}
          <tr class:key={signed}><th scope="row">{name}</th><td class="num">{weekly(A.r, get(A.r), signed)}</td><td class="num">{weekly(B.r, get(B.r), signed)}</td>
            <td class="num muted">{weekly({ ...A.r, weeks: 1 }, (get(B.r) * A.r.weeks - get(A.r) * B.r.weeks) / (A.r.weeks * B.r.weeks), true)}</td></tr>
        {/each}
      {/if}
    </tbody>
  </table></div>
  {#if A.why || B.why}<p class="error-box">{A.why || B.why}</p>{/if}
  <p class="muted">Both with {logins.toLocaleString("en-US")} weekly active logins. All amounts are for one week.</p>
  {#if differs.length}
    <details><summary>{differs.length} {differs.length === 1 ? "assumption is" : "assumptions are"} different</summary>
      <div class="tablebox"><table><tbody>{#each differs as k}<tr><th scope="row">{NAMES[k] ?? FIELDS.find(f => f.key === k)?.label}</th><td class="num">{value(A.c.a, k)}</td><td class="num">{value(B.c.a, k)}</td></tr>{/each}</tbody></table></div></details>
  {:else}<p class="muted">Both use the same assumptions.</p>{/if}
</section>

<style>
  h3 { font-size: 18px; margin: 0 0 12px; }
  .tablebox { overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; min-width: 480px; }
  th, td { text-align: left; font-weight: 400; padding: 9px 14px 9px 0; border-bottom: 1px solid var(--border); }
  thead th { min-width: 130px; }
  select { min-height: 38px; }
  .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  .key { font-weight: 650; }
  .key th, .key td { font-weight: 650; }
  summary { cursor: pointer; padding: 6px 0; }
</style>
