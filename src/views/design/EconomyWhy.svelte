<script lang="ts">
  // New fees minus the old fees they displace, with the numbers that are entered right now.
  import { units, weekly, type Assumptions, type Result } from "../../lib/design/economy";
  import Basis from "../../lib/design/Basis.svelte";
  let { r, a }: { r: Result; a: Assumptions } = $props();
  const each = $derived(units(a));
  const lost = $derived({ order: r.lostToOrders, lot: r.lostToLots, event: r.lostToEvents });
  const worse = $derived(each.filter(u => u.change < 0 && lost[u.id]));
  const c = (n: number) => n.toLocaleString("en-US") + "c";
  const signed = (n: number) => (n < 0 ? "−" : n > 0 ? "+" : "") + c(Math.abs(n));
</script>

<section class="why" class:less={r.added < 0} aria-labelledby="why-title">
  <h3 id="why-title">{r.added < 0 ? "These fees remove less coin than the stalls did" : "Why a fee can remove less coin"} <Basis basis="hypothesis" /></h3>
  <p class="lead" aria-live="polite">
    {#if r.added < 0}The new fees take {weekly(r, r.newFees)} a week. But the stall sales they replace would have paid {weekly(r, r.stallLost)}. So <b>{weekly(r, -r.added)} less</b> is destroyed each week than before.
    {:else if r.added > 0}The new fees take {weekly(r, r.newFees)} a week. {#if r.stallLost}The stall sales they replace would have paid {weekly(r, r.stallLost)}. So {weekly(r, r.added)} more is destroyed each week, not {weekly(r, r.newFees)}.{:else}They replace no stall sales, so all of it is destroyed on top of the old fees.{/if}
    {:else if r.newFees}The new fees take exactly what the replaced stall sales would have paid. Nothing more is destroyed than before.
    {:else}Nobody pays the new fees here, so nothing changes. The lines below show what one use would do.{/if}
  </p>
  <div class="sum" role="group" aria-label="New fees minus lost stall fees">
    <div><b>{weekly(r, r.newFees)}</b><span>new fees</span></div><i aria-hidden="true">−</i>
    <div><b>{weekly(r, r.stallLost)}</b><span>stall fees no longer paid</span></div><i aria-hidden="true">=</i>
    <div class="end"><b>{weekly(r, r.added, true)}</b><span>change in coin destroyed</span></div>
  </div>
  <h4>One at a time, when it replaces stall sales</h4>
  <ul>
    {#each each as u}
      <li class:minus={u.change < 0}>
        <span class="what"><b>{u.name}</b> pays {c(u.fee)}. {#if u.sales}It replaces {u.sales.toLocaleString("en-US")} {u.sales === 1 ? "sale" : "sales"} of {c(u.price)} that each destroyed {c(u.each)}, so {c(u.lost)} in all.{:else}It replaces no purchases.{/if}</span>
        <strong>{u.change ? c(Math.abs(u.change)) + (u.change < 0 ? " less" : " more") : "No change"}<span class="sr"> destroyed. {signed(u.change)}</span></strong>
      </li>
    {/each}
  </ul>
  {#if worse.length && r.added >= 0}<p class="watch"><b>Watch out.</b> {worse.map(u => u.name).join(" and ")} that replaces stall sales still destroys less than those sales did. Other fees hide it in this total.</p>{/if}
  <p class="muted">What the buyer pays the makers or the seller isn't destroyed. It only changes hands.</p>
</section>

<style>
  .why { container-type: inline-size; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); padding: 22px 24px; }
  .less { border: 2px solid var(--bad); }
  h3 { font-size: 18px; margin: 0 0 8px; }
  h4 { font-size: 15px; margin: 22px 0 6px; }
  p { max-width: 74ch; }
  .lead { font-size: 16px; margin: 0; }
  .sum { display: flex; align-items: center; gap: 16px; margin: 20px 0 0; line-height: 1.35; }
  .sum div { display: grid; gap: 2px; }
  .sum b { white-space: nowrap; font-size: 24px; font-weight: 600; line-height: 1.2; }
  .sum span { color: var(--muted); }
  .sum i { font-style: normal; font-size: 24px; color: var(--muted); }
  .end { padding: 10px 16px; border-radius: 12px; background: var(--selected); }
  .less .end { background: color-mix(in srgb, var(--bad) 12%, transparent); }
  .less .end span { color: var(--text); }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 6px 20px; padding: 11px 0; border-bottom: 1px solid var(--border); }
  .what { max-width: 66ch; }
  .minus strong { color: var(--bad); }
  .watch { background: var(--code-bg); border-radius: 12px; padding: 12px 16px; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  @container (max-width: 480px) { .sum { display: grid; gap: 4px; justify-items: start; } .sum .end { padding: 10px 16px; } li { grid-template-columns: 1fr; } }
</style>
