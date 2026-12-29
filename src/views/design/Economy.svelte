<script lang="ts">
  import { ask } from "../../lib/ask";
  import { saveText } from "../../lib/design/notes";
  import { onDestroy } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import { coin, daysOfWork, DEFAULTS, MODEL, ordinaryPay, POPULATIONS, readPartial, readSaved, readStudy, same, scenarios, simulate, toCsv, toJson, validate, weekly, type Assumptions, type Result, type SavedValue } from "../../lib/design/economy";
  import type { Entry } from "../../lib/design/types";
  import Basis from "../../lib/design/Basis.svelte";
  import EconomyFlow from "./EconomyFlow.svelte";
  import EconomyWhy from "./EconomyWhy.svelte";
  import EconomyForm from "./EconomyForm.svelte";
  import EconomyCompare, { type Choice } from "./EconomyCompare.svelte";
  import EconomyCheck from "./EconomyCheck.svelte";

  let { studio, project }: { studio: Studio; project: Project } = $props();
  const study = $derived(readStudy(studio.snapshot?.economy));
  const fromFiles = $derived(Object.keys(study.assumptions).length);
  // Assumptions from the files win over the samples. What they leave out stays a sample value and is named below.
  const start = $derived<Assumptions>({ ...DEFAULTS, ...study.assumptions });

  interface Draft { assumptions: Assumptions; logins: number; left: string; right: string }
  // svelte-ignore state_referenced_locally
  const kept = studio.recall<Partial<Draft>>("economy.draft", {});
  // svelte-ignore state_referenced_locally
  let a = $state.raw<Assumptions>({ ...start, ...readPartial(kept.assumptions) });
  let logins = $state(typeof kept.logins === "number" ? kept.logins : 1_000);
  let left = $state(kept.left ?? "now"), right = $state(kept.right ?? "ready:none");
  let saving: ReturnType<typeof setTimeout> | undefined;
  // A broken number is kept on screen but not remembered.
  const keep = () => { clearTimeout(saving); saving = undefined; if (!validate(a, logins).length) studio.remember("economy.draft", { assumptions: a, logins, left, right }); };
  function later() { clearTimeout(saving); saving = setTimeout(keep, 300); }
  onDestroy(() => { if (saving) keep(); });
  function change(next: Assumptions) { a = next; later(); }

  const problems = $derived(validate(a, logins));
  let last: { r: Result; a: Assumptions; sizes: Result[] } | null = null;
  // While a number is wrong or half typed, the last good result stays, marked as such.
  const view = $derived.by(() => {
    if (problems.length) return { good: last, message: "" };
    try { last = { r: simulate(a, logins), a, sizes: POPULATIONS.map(n => simulate(a, n)) }; return { good: last, message: "" }; }
    catch (e) { return { good: last, message: (e as Error).message }; }
  });
  /** The assumptions behind what's on screen. */
  const now = $derived(view.good?.a ?? a);
  const stale = $derived(!!problems.length || !!view.message);
  const ready = $derived(scenarios(a, start));
  const active = $derived(ready.find(s => same(a, s.change)));
  const files = $derived([...study.cases].map(([name, use]) => ({ id: "file:" + name, name: name.replaceAll("_", " ").replace(/^./, c => c.toUpperCase()), change: use })));

  // ---- saved scenarios. Every save is a new version, so a comparison never changes behind your back.
  type Saved = { entry: Entry<"preset">; name: string; value: SavedValue | null };
  const saved = $derived<Saved[]>(studio.entries("preset").filter(e => e.data.tool === "economy").map(entry => ({ entry, name: entry.data.name, value: readSaved(entry.data.value) })));
  const title = (s: Saved) => s.value ? `${s.name}, version ${s.value.take}` : s.name;
  let name = $state(""), busy = $state(false), message = $state(""), failed = $state("");
  async function act(work: () => Promise<unknown>, done: string) {
    busy = true; message = ""; failed = "";
    try { await work(); message = done; } catch (e) { failed = String(e); } finally { busy = false; }
  }
  async function remove(s: Saved) {
    const { id } = s.entry, name = title(s);
    if (await ask(`Delete “${name}”?`, { ok: "Delete", detail: "This can't be undone.", danger: true })) await act(() => studio.remove(id), `Deleted “${name}”.`);
  }
  function save() {
    const n = name.trim() || active?.name || "My scenario";
    const take = Math.max(0, ...saved.filter(s => s.name === n).map(s => s.value?.take ?? 0)) + 1;
    const value: SavedValue = { model: MODEL, take, logins, assumptions: a, net: simulate(a, logins).net };
    void act(() => studio.save("preset", null, { name: n, tool: "economy", version: 1, value }), `Saved as “${n}, version ${take}”.`);
  }
  function rerun(s: Saved) {
    if (!s.value) return;
    a = s.value.assumptions; logins = s.value.logins; name = s.name; failed = ""; later();
    message = simulate(a, logins).net === s.value.net ? `“${title(s)}” gives the same result as when it was saved.` : `“${title(s)}” now gives another result, because Council's calculation has changed since it was saved.`;
  }
  async function download(text: string, end: "json" | "csv") {
    const file = `economy-${(name.trim() || active?.name || "scenario").replace(/[^\p{L}\p{N}]+/gu, "-").toLowerCase()}.${end}`;
    try { if (await saveText(file, text, end === "csv" ? "text/csv" : "application/json")) { message = `Saved as ${file}.`; failed = ""; } }
    catch (e) { failed = String(e); }
  }
  const label = $derived(name.trim() || active?.name || "My scenario");

  const choices = $derived<Choice[]>([
    { id: "now", name: "Entered now", group: "Now", a: now, logins },
    ...ready.map(s => ({ id: "ready:" + s.id, name: s.name, group: "Ready scenarios", a: { ...now, ...s.change }, logins })),
    ...files.map(s => ({ id: s.id, name: s.name, group: "From the files", a: { ...now, ...s.change }, logins })),
    ...saved.flatMap(s => s.value ? [{ id: s.entry.id, name: title(s), group: "Saved", a: s.value.assumptions, logins }] : []),
  ]);
  let comparison = $state<HTMLElement>();
  const most = $derived(Math.max(1, ...(view.good?.sizes ?? []).map(r => Math.abs(r.net))));
  const missing = [
    ["Players online at the same time", "nobody has measured it here. Weekly active logins count everyone who logs in during the week, which is a different and much larger number. The simulator doesn't use it."],
    ["Staple prices", "the files hold no measured prices for food, tools or materials. The simulator keeps every price fixed."],
    ["Real use of the new services", "they don't exist yet. How much they're used is something you enter."],
    ["Real trade", "the amounts paid between players come from your assumptions, not from the game."],
    ["Inflation", "it needs measured prices over time. A surplus alone doesn't prove it."],
  ];
</script>

<div class="economy">
  <header>
    <h2>Economy</h2>
    <p class="muted">A place to try out fees and rates for {studio.snapshot?.project ?? project.name}. New fees are proposals. Nothing here changes the game.</p>
    {#if fromFiles}<p class="muted">The files filled in {fromFiles} of {Object.keys(DEFAULTS).length} assumptions. {fromFiles < Object.keys(DEFAULTS).length ? "The rest start as invented sample values." : ""}</p>
    {:else}<p class="muted"><b>It starts with invented sample values.</b> {study.rows.length ? "Your files have results but not the assumptions behind them." : "Your files have no economy study."} Enter your game's numbers under “All assumptions”.</p>{/if}
  </header>

  <div class="pick">
    <div class="chips" role="group" aria-label="Ready scenarios">
      {#each ready as s (s.id)}<button aria-pressed={active?.id === s.id} title={s.about} onclick={() => change({ ...a, ...s.change })}>{s.name}</button>{/each}
    </div>
    {#if files.length}<label>From the files <select value={files.find(s => same(a, s.change))?.id ?? ""} onchange={e => { const s = files.find(x => x.id === e.currentTarget.value); if (s) change({ ...a, ...s.change }); }}><option value="">choose</option>{#each files as s}<option value={s.id}>{s.name}</option>{/each}</select></label>{/if}
    <label>Weekly active logins <select value={logins} onchange={e => { logins = Number(e.currentTarget.value); later(); }}>{#each POPULATIONS as n}<option value={n}>{n.toLocaleString("en-US")}</option>{/each}</select></label>
  </div>
  <p class="about">{active?.about ?? "Your own mix."}</p>

  {#if stale}
    <div class="error-box" role="alert"><b>{view.good ? "The results below are from before this change." : "There's no result yet."}</b>
      {#if view.message}<p>{view.message}</p>{:else}<ul>{#each problems as p}<li>{p.message}</li>{/each}</ul>{/if}</div>
  {/if}

  {#if view.good}{@const { r, sizes } = view.good}{@const days = daysOfWork(view.good.a)}
    <div class="results" class:stale>
      <div class="headline" aria-live="polite">
        <p class="hero">{weekly(r, r.net, true)}<span>a week</span></p>
        <p class="sentence">{#if r.net > 0}The game makes {weekly(r, r.minted)} and destroys {weekly(r, r.destroyed)}, so <b>{weekly(r, r.net)} more coin</b> exists after a week.{:else if r.net < 0}The game destroys {weekly(r, r.destroyed)} and makes only {weekly(r, r.minted)}, so <b>{weekly(r, -r.net)} less coin</b> exists after a week.{:else}The game makes and destroys the same {weekly(r, r.minted)}. The amount of coin stays level.{/if}
          {#if r.added}Without the new fees the net change would be {weekly(r, r.netBefore, true)}.{/if}</p>
        <p class="muted">{r.net > 0 ? "A surplus alone doesn't prove inflation. Prices also depend on what there is to buy and how much coin people keep." : r.net < 0 ? "A shortfall alone doesn't prove that prices fall. Look at whether newcomers can still earn a living." : "A level supply alone doesn't prove stable prices."} 10,000c = 1 gold.</p>
      </div>

      <EconomyWhy {r} a={view.good.a} />

      <section class="use" aria-labelledby="use-title">
        <h3 id="use-title">How much are the new services used? <Basis basis="hypothesis" /></h3>
        <p class="muted">Move these to see when a fee helps and when it backfires.</p>
        <EconomyForm {a} {problems} groups={["use"]} plain onchange={change} />
        <p class="live"><b>{r.added < 0 ? `The new fees destroy ${weekly(r, -r.added)} less a week than the stalls did.` : r.added > 0 ? `The new fees destroy ${weekly(r, r.added)} more a week.` : "The new fees change nothing."}</b> Net change: {weekly(r, r.net, true)}.</p>
      </section>

      <EconomyFlow {r} a={view.good.a} />

      <section aria-labelledby="sizes-title">
        <h3 id="sizes-title">With more or fewer players</h3>
        <div class="tablebox"><table class="sizes">
          <thead><tr><th scope="col">Weekly active logins</th><th scope="col" class="num">Made</th><th scope="col" class="num">Destroyed</th><th scope="col" class="num">By new fees, after losses</th><th scope="col" class="num">Net change a week</th><td class="barcell"></td></tr></thead>
          <tbody>{#each sizes as s (s.logins)}
            <tr class:here={s.logins === r.logins}><th scope="row">{s.logins.toLocaleString("en-US")}</th><td class="num">{weekly(s, s.minted)}</td><td class="num">{weekly(s, s.destroyed)}</td><td class="num">{weekly(s, s.added, true)}</td><td class="num"><b>{weekly(s, s.net, true)}</b></td>
              <td class="barcell" aria-hidden="true" title={weekly(s, s.net, true)}><i class:down={s.net < 0} style:width="{100 * Math.abs(s.net) / most}%"></i></td></tr>{/each}</tbody>
        </table></div>
        <p class="muted">Every rate is per player, so the net change for one player is the same in each row: {coin(r.net / r.weeks / r.logins, true)} a week. A real town of another size may behave differently.</p>
      </section>

      <div class="pair">
        <section aria-labelledby="new-title">
          <h3 id="new-title">Can a newcomer afford it?</h3>
          <p class="figure">{days === null ? "Never" : `${days.toLocaleString("en-US")} ${days === 1 ? "day" : "days"}`}</p>
          <p>{#if days === null}Ordinary jobs pay nothing with these assumptions, so nobody can save for it.{:else}of ordinary work for {view.good.a.purchase.trim() || "the purchase"} at {coin(view.good.a.purchasePrice)}. A week of jobs pays {coin(ordinaryPay(view.good.a))} over {view.good.a.playDays} {view.good.a.playDays === 1 ? "day" : "days"}.{/if}</p>
          <p class="muted">Counts jobs only, and assumes that nothing is spent on the way.</p>
        </section>
        <section aria-labelledby="trade-title">
          <h3 id="trade-title">How much is traded?</h3>
          <p class="figure">{weekly(r, r.serviceTrade + r.stallTrade)}</p>
          <p>a week goes from player to player: {weekly(r, r.stallTrade)} at stalls and {weekly(r, r.serviceTrade)} through orders and auctions.</p>
          <p class="muted">A lively market can move a lot of coin and still destroy very little.</p>
        </section>
      </div>

      <div bind:this={comparison}><EconomyCompare {choices} {logins} {left} {right} onpick={(side, id) => { if (side === "left") left = id; else right = id; later(); }} /></div>
    </div>
  {/if}

  <section aria-labelledby="all-title">
    <h3 id="all-title">All assumptions</h3>
    <EconomyForm {a} {problems} groups={["made", "today", "fees", "held", "buy"]} onchange={change} />
  </section>

  <section aria-labelledby="save-title">
    <h3 id="save-title">Save and share</h3>
    <form class="tools" onsubmit={e => { e.preventDefault(); save(); }}>
      <input type="text" aria-label="Name of the scenario" placeholder={active?.name ?? "My scenario"} maxlength="80" bind:value={name} />
      <button class="primary" disabled={stale || busy}>Save</button>
      <button type="button" disabled={stale} onclick={() => download(toJson(label, a, logins, studio.snapshot?.revision ?? ""), "json")}>Export JSON</button>
      <button type="button" disabled={stale} onclick={() => download(toCsv(label, a), "csv")}>Export CSV</button>
      <button type="button" onclick={() => { a = start; logins = 1_000; message = fromFiles ? "Back to the values from the files." : "Back to the sample values."; failed = ""; later(); }}>Reset</button>
    </form>
    <div aria-live="polite">{#if failed}<p class="error-box">{failed}</p>{:else if message}<p class="muted">{message}</p>{/if}</div>
    {#if saved.length}
      <ul class="saved">{#each saved as s (s.entry.id)}
        <li><span><b>{title(s)}</b><small class="muted">{s.value ? `${weekly({ weeks: s.value.assumptions.weeks } as Result, s.value.net, true)} a week, ${s.value.logins.toLocaleString("en-US")} logins` : "It was saved in a form that this version of Council can't read."} · {new Date(s.entry.created_at).toLocaleDateString()}{s.entry.revision !== studio.snapshot?.revision ? " · made with earlier files" : ""}</small></span>
          {#if s.value}<button onclick={() => rerun(s)} aria-label="Run {title(s)} again">Run again</button><button onclick={() => { left = "now"; right = s.entry.id; later(); comparison?.scrollIntoView({ block: "start" }); }} aria-label="Compare {title(s)} with what's entered now">Compare</button>{/if}
          <button class="ghost danger" disabled={busy} onclick={() => remove(s)} aria-label="Delete {title(s)}">Delete</button></li>{/each}</ul>
    {:else}<p class="muted">Nothing saved yet. Saving under the same name keeps the earlier version too.</p>{/if}
  </section>

  {#if study.rows.length}<EconomyCheck {study} {a} />{/if}

  <section aria-labelledby="none-title">
    <h3 id="none-title">What nobody knows yet</h3>
    <dl>{#each missing as [what, why]}<div><dt>{what}</dt><dd><b>Not available:</b> {why}</dd></div>{/each}</dl>
  </section>
</div>

<style>
  .economy { max-width: 980px; font-size: 15px; line-height: 1.6; }
  .economy, .results { display: grid; grid-template-columns: minmax(0, 1fr); gap: 40px; }
  .stale > :global(:not(.use)) { opacity: 0.55; }
  h2 { font-size: 24px; margin: 0 0 6px; }
  h3 { font-size: 18px; margin: 0 0 8px; }
  header p { margin: 0 0 4px; max-width: 76ch; }
  p { max-width: 76ch; }
  .pick { display: flex; flex-wrap: wrap; gap: 14px 22px; align-items: center; margin-bottom: -28px; }
  .pick label { display: flex; align-items: center; gap: 10px; }
  .pick select { width: auto; min-height: 38px; }
  .chips { display: flex; flex-wrap: wrap; gap: 8px; }
  .chips button { border-radius: 12px; min-height: 38px; padding: 0 14px; font-weight: 550; }
  .chips button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); border-color: transparent; }
  .about { margin: 0 0 -20px; }
  .error-box ul { margin: 4px 0 0; padding-left: 20px; }
  .hero { font-size: 48px; font-weight: 600; line-height: 1.1; margin: 0 0 12px; }
  .hero span { font-size: 18px; font-weight: 400; color: var(--muted); margin-left: 12px; }
  .sentence { font-size: 18px; line-height: 1.55; margin: 0 0 8px; }
  .headline .muted { margin: 0; }
  .use p { margin: 0 0 8px; }
  .use .live { background: var(--code-bg); border-radius: 12px; padding: 12px 16px; margin: 0; }
  .tablebox { overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; }
  th, td { text-align: left; font-weight: 400; padding: 10px 16px 10px 0; border-bottom: 1px solid var(--border); }
  thead th { color: var(--muted); vertical-align: bottom; }
  .num { text-align: right; font-variant-numeric: tabular-nums; white-space: nowrap; }
  thead .num { white-space: normal; }
  .here { background: var(--selected); }
  tbody th { padding-left: 10px; }
  .barcell { width: 20%; min-width: 90px; padding-right: 8px; }
  .barcell i { display: block; height: 12px; min-width: 2px; border-radius: 0 4px 4px 0; background: var(--accent); }
  .barcell .down { background: var(--bad); }
  .pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 300px), 1fr)); gap: 32px; }
  .pair p { margin: 0 0 6px; }
  .figure { font-size: 28px; font-weight: 600; line-height: 1.3; }
  .tools { display: flex; flex-wrap: wrap; gap: 10px; }
  .tools input { width: 260px; max-width: 100%; }
  .tools input, .tools button { min-height: 38px; }
  .saved { list-style: none; padding: 0; margin: 14px 0 0; }
  .saved li { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; padding: 12px 0; border-bottom: 1px solid var(--border); }
  .saved span { flex: 1 1 240px; }
  .saved small { display: block; font-size: 13px; }
  dl { margin: 0; display: grid; gap: 14px; }
  dt { font-weight: 600; }
  dd { margin: 0; max-width: 76ch; }
  @container (max-width: 480px) { .sizes :is(th, td):nth-child(2), .sizes :is(th, td):nth-child(3) { display: none; } }
  @container (max-width: 620px) { .barcell { display: none; } .hero { font-size: 40px; } th, td { padding-right: 12px; } }
</style>
