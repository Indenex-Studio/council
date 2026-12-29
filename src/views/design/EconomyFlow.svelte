<script lang="ts">
  // Where coin comes from, where it leaves the game, and what only changes hands. Three ways to read the same
  // numbers: a picture, a stacked list on narrow screens, and a table.
  import { inYear, units, weekly, type Assumptions, type Result } from "../../lib/design/economy";
  import Basis from "../../lib/design/Basis.svelte";
  let { r, a }: { r: Result; a: Assumptions } = $props();
  let table = $state(false), paused = $state(false);

  interface Flow { name: string; value: number; note?: string; proposed?: boolean }
  const made = $derived<Flow[]>([{ name: "Jobs", value: r.jobMint }, { name: "Party hunts", value: r.huntMint }, { name: "Other new coin", value: r.otherMint }]);
  const gone = $derived<Flow[]>([
    { name: "Land tax", value: r.land },
    { name: "Stall fees", value: r.stallKept, note: r.stallLost ? `${weekly(r, r.stallLost)} less than before` : undefined },
    { name: "Order fees", value: r.orderFees, proposed: true }, { name: "Auction fees", value: r.lotFees, proposed: true }, { name: "Event fees", value: r.eventFees, proposed: true },
  ]);
  const between = $derived<Flow[]>([{ name: "Buyers pay makers and sellers", value: r.serviceTrade, note: "Through orders and auctions", proposed: true }, { name: "Purchases at stalls", value: r.stallTrade, note: "Before the stall fee" }]);
  const held = $derived<Flow[]>([{ name: "Reserved for unfinished orders", value: r.reserved, proposed: true }, { name: "Paid into the town treasury", value: r.treasury }]);
  const top = $derived(Math.max(1, ...made.map(x => x.value), ...gone.map(x => x.value)));
  const thick = (v: number) => v ? Math.max(1.5, 20 * v / top) : 1;

  // Beside each other where there's room. With both side panels open, from top to bottom instead.
  interface Box { x: number; y: number; w: number; h: number }
  let width = $state(0);
  function measure(el: HTMLElement) {
    if (typeof ResizeObserver === "undefined") return; // Tests have no layout.
    const seen = new ResizeObserver(() => { width = el.clientWidth; });
    seen.observe(el);
    return () => seen.disconnect();
  }
  const tall = $derived(width > 0 && width < 660);
  const at = $derived(tall ? {
    w: 540, h: 474, purse: { x: 158, y: 172, w: 224, h: 124 }, head: [18, 466],
    made: made.map((_, i): Box => ({ x: i * 185, y: 32, w: 170, h: 52 })), gone: gone.map((_, i): Box => ({ x: i * 110, y: 384, w: 100, h: 52 })),
    between: { x: 0, y: 186, w: 122, h: 96 }, held: { x: 418, y: 186, w: 122, h: 96 },
  } : {
    w: 880, h: 446, purse: { x: 330, y: 62, w: 220, h: 220 }, head: [18, 18],
    made: made.map((_, i): Box => ({ x: 0, y: 62 + i * 84, w: 206, h: 52 })), gone: gone.map((_, i): Box => ({ x: 674, y: 34 + i * 62, w: 206, h: 52 })),
    between: { x: 140, y: 360, w: 290, h: 74 }, held: { x: 450, y: 360, w: 290, h: 74 },
  });
  /** Lines meet the purse beside each other, not on top of each other. */
  function line(list: Flow[], i: number, side: "made" | "gone") {
    const b = at[side][i], p = at.purse, part = (i + 1) / (list.length + 1);
    const [x1, y1, x2, y2] = tall
      ? side === "made" ? [b.x + b.w / 2, b.y + b.h, p.x + p.w * part, p.y] : [p.x + p.w * part, p.y + p.h, b.x + b.w / 2, b.y]
      : side === "made" ? [b.x + b.w, b.y + b.h / 2, p.x, p.y + p.h * part] : [p.x + p.w, p.y + p.h * part, b.x, b.y + b.h / 2];
    return tall ? `M${x1} ${y1} C${x1} ${(y1 + y2) / 2} ${x2} ${(y1 + y2) / 2} ${x2} ${y2}` : `M${x1} ${y1} C${(x1 + x2) / 2} ${y1} ${(x1 + x2) / 2} ${y2} ${x2} ${y2}`;
  }
  // What one player pays, another one gets: a loop. Coin set aside only goes out.
  const loop = $derived(tall ? ["M158 214 L122 214", "M122 254 L158 254"] : ["M395 282 C395 330 300 322 290 360", "M330 360 C340 330 425 335 425 282"]);
  const aside = $derived(tall ? "M382 234 L418 234" : "M485 282 C485 330 590 325 590 360");
  const groups = $derived([
    { title: "Newly made", about: "New coin that enters players' purses.", tone: "in", list: made, total: r.minted },
    { title: "Destroyed", about: "Coin that leaves the game for good.", tone: "out", list: gone, total: r.destroyed },
    { title: "Paid between players", about: "Coin that changes hands. None is made or destroyed.", tone: "move", list: between, total: r.serviceTrade + r.stallTrade },
    { title: "Set aside", about: "Coin that still exists, but isn't in a purse.", tone: "move", list: held, total: r.reserved + r.treasury },
  ]);
  const event = $derived(units(a)[2]);
</script>

<section aria-labelledby="flow-title" {@attach measure}>
  <div class="bar">
    <h3 id="flow-title">Where the coin goes in a week</h3>
    <div class="switch" role="group" aria-label="Show as">
      <button aria-pressed={!table} onclick={() => (table = false)}>Picture</button><button aria-pressed={table} onclick={() => (table = true)}>Table</button>
      {#if !table}<button class="pause" aria-pressed={paused} onclick={() => (paused = !paused)}>{paused ? "Move" : "Hold still"}</button>{/if}
    </div>
  </div>
  {#if table}
    <div class="tablebox"><table>
      <caption class="muted">Copper and gold a week for {r.logins.toLocaleString("en-US")} weekly active logins</caption>
      <thead><tr><th scope="col">Flow</th><th scope="col">What happens to the coin</th><th scope="col" class="num">A week</th></tr></thead>
      {#each groups as g}<tbody>
        {#each g.list as x}<tr><th scope="row">{x.name}{#if x.proposed} <Basis basis="hypothesis" />{/if}</th><td>{g.title}</td><td class="num">{weekly(r, x.value)}</td></tr>{/each}
      </tbody>{/each}
      <tfoot><tr><th scope="row">Net change</th><td>Made minus destroyed</td><td class="num">{weekly(r, r.net, true)}</td></tr></tfoot>
    </table></div>
  {:else}
    <svg viewBox="0 0 {at.w} {at.h}" role="img" class:paused class:tall aria-label="{weekly(r, r.minted)} made and {weekly(r, r.destroyed)} destroyed a week. Net change {weekly(r, r.net, true)}. Paid between players: {weekly(r, r.serviceTrade + r.stallTrade)}. Set aside: {weekly(r, r.reserved + r.treasury)}. The table has every number.">
      <text class="head" x="0" y={at.head[0]}>Newly made <tspan class="soft">{weekly(r, r.minted)}</tspan></text>
      <text class="head" x={tall ? 0 : at.w} y={at.head[1]} text-anchor={tall ? "start" : "end"}>Destroyed <tspan class="soft">{weekly(r, r.destroyed)}</tspan></text>
      {#each made as x, i}{@const b = at.made[i]}{@const d = line(made, i, "made")}
        <path class="in" class:none={!x.value} {d} stroke-width={thick(x.value)}><title>{x.name}: {weekly(r, x.value)} a week</title></path>
        {#if x.value}<path class="coins" {d} />{/if}
        <rect class="box" x={b.x} y={b.y} width={b.w} height={b.h} rx="12" />
        <text x={b.x + 14} y={b.y + 22}>{x.name}</text><text class="value" x={b.x + 14} y={b.y + 41}>{weekly(r, x.value)}</text>
      {/each}
      {#each gone as x, i}{@const b = at.gone[i]}{@const d = line(gone, i, "gone")}{@const pad = tall ? 9 : 14}
        <path class="out" class:none={!x.value} {d} stroke-width={thick(x.value)}><title>{x.name}: {weekly(r, x.value)} a week</title></path>
        {#if x.value}<path class="coins" {d} />{/if}
        <rect class="box" class:proposed={x.proposed} x={b.x} y={b.y} width={b.w} height={b.h} rx="12" />
        <text x={b.x + pad} y={b.y + 22}>{x.name}{#if x.proposed && !tall}<tspan class="tag" dx="8">proposed</tspan>{/if}</text>
        <text class="value" x={b.x + pad} y={b.y + 41}>{weekly(r, x.value)}{#if x.note && !tall}<tspan class="tag" dx="8">{x.note}</tspan>{/if}</text>
      {/each}
      {#each loop as d}<path class="move" {d} />{#if r.serviceTrade + r.stallTrade}<path class="coins slow" {d} />{/if}{/each}
      <path class="move" d={aside} />{#if r.reserved + r.treasury}<path class="coins slow" d={aside} />{/if}
      <rect class="purse" x={at.purse.x} y={at.purse.y} width={at.purse.w} height={at.purse.h} rx="18" />
      <g text-anchor="middle" transform="translate({at.purse.x + at.purse.w / 2} {at.purse.y + (tall ? 0 : 34)})">
        <text class="head" y="28">Players' purses</text><text class="big" y="62">{weekly(r, r.purses, true)}</text>
        <text class="soft" y="84">a week, or {weekly(r, r.net, true)}</text><text class="soft" y="104">with coin set aside</text>
      </g>
      <rect class="box soft-box" x={at.between.x} y={at.between.y} width={at.between.w} height={at.between.h} rx="12" /><rect class="box soft-box" x={at.held.x} y={at.held.y} width={at.held.w} height={at.held.h} rx="12" />
      {#if tall}
        <text x="12" y="211">Paid between</text><text x="12" y="229">players</text><text class="value" x="12" y="251">{weekly(r, r.serviceTrade + r.stallTrade)}</text><text class="tag" x="12" y="270">Not destroyed</text>
        <text x="430" y="211">Set aside</text><text class="value" x="430" y="233">{weekly(r, r.reserved + r.treasury)}</text><text class="tag" x="430" y="252">Orders and</text><text class="tag" x="430" y="268">town treasury</text>
        <text class="tag" x={at.w} y="466" text-anchor="end">Dashed boxes are proposed fees</text>
      {:else}
        <text x="156" y="384">Paid between players</text><text class="value" x="156" y="404">{weekly(r, r.serviceTrade + r.stallTrade)}</text><text class="tag" x="156" y="423">Changes hands. Nothing is destroyed.</text>
        <text x="466" y="384">Set aside</text><text class="value" x="466" y="404">{weekly(r, r.reserved + r.treasury)}</text><text class="tag" x="466" y="423">Orders and treasury. It still exists.</text>
      {/if}
    </svg>
    <div class="stack">
      {#each groups as g}
        <div><h4>{g.title} <span>{weekly(r, g.total)}</span></h4><p class="muted">{g.about}</p>
          <ul>{#each g.list as x}<li><span>{x.name}{#if x.proposed}, proposed{/if}</span><b>{weekly(r, x.value)}</b>
            <i class={g.tone} style:width="{x.value ? Math.max(1, 100 * x.value / Math.max(1, ...g.list.map(y => y.value))) : 0}%"></i>{#if x.note}<small class="muted">{x.note}</small>{/if}</li>{/each}</ul></div>
      {/each}
    </div>
    <p class="muted key"><span><i class="in"></i>Made</span><span><i class="out"></i>Destroyed</span><span><i class="move"></i>Changes hands or is set aside</span>{#if r.minted}<span>A wider line carries more coin.</span>{/if}</p>
  {/if}
  {#if r.turnedAway}
    <p class="note"><b>{r.requested.toLocaleString("en-US")} sponsors ask for {r.places.toLocaleString("en-US")} {r.places === 1 ? "place" : "places"} in {r.weeks} weeks.</b> {r.eventsHeld.toLocaleString("en-US")} {r.eventsHeld === 1 ? "event is" : "events are"} held and pay {event.fee.toLocaleString("en-US")}c each. The other {r.turnedAway.toLocaleString("en-US")} get their whole payment back, so extra demand destroys nothing more.</p>
  {/if}
  <p class="muted year"><Basis basis="forecast" /> If every week of a year were like this one, the net change would be {weekly({ ...r, weeks: 1 }, inYear(r), true)} in 52 weeks. This only repeats one week. It isn't evidence about a year.</p>
</section>

<style>
  section { container-type: inline-size; }
  .bar { display: flex; flex-wrap: wrap; align-items: center; gap: 10px; margin-bottom: 14px; }
  h3 { font-size: 18px; margin: 0 auto 0 0; }
  .switch { display: flex; gap: 6px; }
  .switch button { border-radius: 10px; min-height: 34px; }
  .switch button[aria-pressed="true"] { background: var(--selected); }
  svg { width: 100%; max-width: 920px; height: auto; display: block; font-size: 14px; }
  text { fill: var(--text); }
  .tall .tag { font-size: 13px; }
  .head { font-size: 15px; font-weight: 600; }
  .soft { fill: var(--muted); font-weight: 400; }
  .value { font-weight: 650; }
  .tag { fill: var(--muted); font-size: 12px; font-weight: 400; }
  .big { font-size: 27px; font-weight: 650; }
  .box, .purse { fill: var(--surface); stroke: var(--border); }
  .box.proposed { stroke: var(--muted); stroke-dasharray: 5 4; }
  .soft-box { fill: var(--code-bg); }
  .purse { fill: var(--selected); }
  path { fill: none; }
  path.in { stroke: var(--accent); opacity: 0.5; }
  path.out { stroke: var(--bad); opacity: 0.5; }
  path.none { stroke: var(--border); stroke-dasharray: 3 5; opacity: 1; }
  path.move { stroke: var(--muted); stroke-width: 2; stroke-dasharray: 5 5; opacity: 0.7; }
  .coins { display: none; }
  .pause { display: none; }
  @media (prefers-reduced-motion: no-preference) {
    .pause { display: inline-block; }
    .coins { display: block; stroke: var(--text); stroke-width: 5; stroke-linecap: round; stroke-dasharray: 0.1 34; opacity: 0.55; animation: coins 1.8s linear infinite; }
    .coins.slow { animation-duration: 2.8s; stroke-width: 4; }
    .paused .coins { animation-play-state: paused; }
  }
  @keyframes coins { from { stroke-dashoffset: 34.1; } to { stroke-dashoffset: 0; } }
  .stack { display: none; gap: 22px; }
  h4 { font-size: 15px; margin: 0; display: flex; justify-content: space-between; }
  .stack p { margin: 2px 0 10px; }
  ul { list-style: none; margin: 0; padding: 0; display: grid; gap: 12px; }
  li { display: grid; grid-template-columns: 1fr auto; gap: 4px 12px; }
  li b { font-weight: 600; font-variant-numeric: tabular-nums; }
  li i { grid-column: 1 / -1; height: 8px; border-radius: 0 4px 4px 0; }
  li small { grid-column: 1 / -1; font-size: 13px; }
  i.in { background: var(--accent); } i.out { background: var(--bad); } i.move { background: var(--muted); }
  .key { display: flex; flex-wrap: wrap; gap: 6px 18px; margin: 12px 0 0; }
  .key i { display: inline-block; width: 18px; height: 6px; border-radius: 3px; margin-right: 7px; vertical-align: 2px; }
  .note { background: var(--code-bg); border-radius: 12px; padding: 14px 16px; margin: 16px 0 0; max-width: 76ch; }
  .year { margin: 16px 0 0; max-width: 76ch; }
  .tablebox { overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; }
  caption { text-align: left; padding-bottom: 8px; }
  th, td { text-align: left; font-weight: 400; padding: 9px 12px 9px 0; border-bottom: 1px solid var(--border); }
  thead th { color: var(--muted); }
  tfoot th, tfoot td { font-weight: 650; }
  .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; padding-right: 0; }
  @container (max-width: 470px) { svg { display: none; } .stack { display: grid; } .key, .pause { display: none; } }
</style>
