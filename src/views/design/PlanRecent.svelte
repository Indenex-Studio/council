<script lang="ts">
  // What happened to the cards in the last while: worked on, completed and pushed. It reads again by itself while it is open.
  import { onMount, untrack } from "svelte";
  import { api, type Project } from "../../lib/api.svelte";
  import { MOST_MINUTES, ago, span, type Plan, type PlanCard, type Recent, type RecentItem } from "../../lib/design/plan";
  import { summarize, summaries } from "../../lib/design/planSummary.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import Markdown from "../../lib/Markdown.svelte";
  import { app } from "../../lib/state.svelte";

  let { plan, studio, project, card, oncard }: {
    plan: Plan; studio: Studio; project: Project; /** The card that is open beside this. */ card: string | null; oncard: (c: PlanCard, from: HTMLElement) => void;
  } = $props();
  const TIMES = [15, 30, 60, 240, MOST_MINUTES], EVERY = 60_000;
  // svelte-ignore state_referenced_locally
  let minutes = $state(studio.recall("planRecent", 60));
  $effect(() => studio.remember("planRecent", minutes));

  let recent = $state.raw<Recent | null>(null), failed = $state(""), loading = $state(false), run = 0;
  /** How long a time the list on screen is about. */
  let shown = $state(0);
  async function load() {
    const mine = ++run, asked = minutes;
    loading = true;
    try { const r = await api.designPlanRecent(project.id, asked); if (mine === run) { recent = r; shown = asked; failed = ""; } }
    catch (e) { if (mine === run) failed = String(e); }
    finally { if (mine === run) loading = false; }
  }
  $effect(() => { void minutes; untrack(() => void load()); });
  onMount(() => {
    // A slow answer isn't asked for a second time.
    const t = setInterval(() => { if (!document.hidden && !loading) void load(); }, EVERY);
    return () => { run++; clearInterval(t); };
  });

  /** A number of the reader's own. What isn't one puts the old one back. */
  function own(e: Event) {
    const el = e.currentTarget as HTMLInputElement, n = Math.round(Number(el.value));
    if (el.value.trim() && Number.isFinite(n)) minutes = Math.min(MOST_MINUTES, Math.max(1, n));
    el.value = String(minutes);
  }

  type Fact = "worked" | "completed" | "merged" | "pushed";
  const FACTS: readonly [Fact, string][] = [["worked", "Worked on"], ["completed", "Completed"], ["merged", "Merged"], ["pushed", "Pushed"]];
  /** A merge doesn't complete a card by itself, so it has a number of its own. */
  const did = (i: RecentItem, f: Fact) => f === "merged" ? !!i.pushed?.merged : !!i[f];
  let only = $state<Fact | null>(null);
  const written = $derived(summaries[project.id]);
  const items = $derived(recent?.items ?? []);
  const list = $derived(only ? items.filter(i => did(i, only!)) : items);
  const FEW = 10;
  const unfinished = $derived(recent?.unfinished ?? []);
  let all = $state(false);
  const cardOf = (i: RecentItem) => plan.cards.find(c => c.id === i.card);
  const partOf = (i: RecentItem) => plan.parts.find(p => p.id === cardOf(i)?.part)?.title;
  function open(i: RecentItem, from: HTMLElement) {
    const c = cardOf(i);
    if (c) oncard(c, from);
    else if (i.thread) app.view = { kind: "thread", id: i.thread, projectId: project.id };
  }
  const pushes = (p: NonNullable<RecentItem["pushed"]>) => [p.merged ? `Merged #${p.merged}` : "", p.times ? `Pushed${p.times > 1 ? ` ${p.times} times` : ""}` : ""].filter(Boolean).join(" · ");
</script>

<div class="times">
  <span id="recent-last">In the last</span>
  <div class="views" role="group" aria-labelledby="recent-last">{#each TIMES as t}<button aria-pressed={minutes === t} onclick={() => (minutes = t)}>{t === 60 ? "1 hour" : span(t)}</button>{/each}</div>
  <label>or <input type="number" min="1" max={MOST_MINUTES} value={minutes} onchange={own} /> minutes</label>
</div>

{#if failed}<p class="bad" role="alert">The recent work couldn't be read. {failed} <button class="ghost" onclick={load}>Try again</button></p>{/if}
{#if recent?.problem}<p class="warn" role="status">{recent.problem}</p>{/if}
{#if recent}
  <div class="facts" role="group" aria-label="Show only" class:old={shown !== minutes}>
    {#each FACTS as [id, name]}<button aria-pressed={only === id} onclick={() => (only = only === id ? null : id)}><strong>{items.filter(i => did(i, id)).length}</strong>{name}</button>{/each}
  </div>
  {#if items.length || written}
    <section class="summary" aria-label="Summary" aria-busy={!!written?.busy}>
      <div class="ask">
        <button disabled={!!written?.busy || !items.length} onclick={() => summarize(project.id, minutes)}>{written?.busy ? "Summarizing…" : `Summarize the last ${span(minutes)}`}</button>
        <small role="status">{#if written?.busy}Reading the work of the last {span(written.busy)}. This can take a minute.{:else if written?.done}The last {span(written.minutes)}, written {ago(written.done.until, recent.until)} by {written.done.account}{:else}A model on your account reads the work and tells you what happened. Only when you ask.{/if}</small>
      </div>
      {#if written?.failed}<p class="bad" role="alert">The summary couldn't be written. {written.failed}</p>{/if}
      {#if written?.done}
        <div class="text" class:old={!!written.busy}><Markdown text={written.done.text} projectId={project.id} /></div>
        {#if written.done.left_out}<p class="warn">It covers the newest {written.done.cards} cards. {written.done.left_out} older ones didn't fit, so choose a shorter time for those.</p>{/if}
        {#if written.done.problem}<p class="warn">{written.done.problem}</p>{/if}
      {/if}
    </section>
  {/if}
  {#snippet rows(list: RecentItem[], until: number)}
    <ol class:old={shown !== minutes}>
      {#each list as i (i.card ?? i.thread)}
        <li><button class:selected={!!i.card && card === i.card} data-card={i.card} onclick={e => open(i, e.currentTarget)}>
          <span class="top"><strong>{i.title}</strong><small>{ago(i.at, until)}</small></span>
          {#if i.worked?.said}<span class="said">{i.worked.said}</span>{/if}
          <span class="what">
            {#if i.completed}<span class="chip done" title={i.completed.why}>Completed</span>{/if}
            {#if i.pushed}<span class="chip pushed">{pushes(i.pushed)}</span>{/if}
            {#if i.worked}<span class="chip">Worked on by {i.worked.workers.map(n => "T" + n).join(", ")}</span>{/if}
            <small>{i.card ? [i.number ? "#" + i.number : "", partOf(i)].filter(Boolean).join(" · ") : "Not on the board"}</small>
          </span></button></li>
      {/each}
    </ol>
  {/snippet}
  {#if list.length}{@render rows(list, recent.until)}
  {:else}<p class="none">{items.length ? `Nothing was ${only === "worked" ? "worked on" : only} in the last ${span(shown)}.` : `Nothing happened in the last ${span(shown)}. Choose a longer time to look further back.`}</p>{/if}
  {#if !only && unfinished.length}
    <section class="quiet" aria-labelledby="recent-quiet">
      <h3 id="recent-quiet">Unfinished, but quiet <span>{unfinished.length}</span></h3>
      <p class="none">Started and never marked done, and nothing happened in the last {span(shown)}. The time is that of the last sign.</p>
      {@render rows(all ? unfinished : unfinished.slice(0, FEW), recent.until)}
      {#if unfinished.length > FEW}<button aria-expanded={all} onclick={() => (all = !all)}>{all ? "Show fewer" : `Show all ${unfinished.length}`}</button>{/if}
    </section>
  {/if}
{:else if loading}<p class="none">Looking at what happened…</p>{/if}

<style>
  button { min-height: 38px; border-radius: 10px; }
  .times { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 12px; margin-bottom: 16px; }
  .views { display: flex; border: 1px solid var(--border); border-radius: 12px; overflow: hidden; background: var(--surface); }
  .views button { border: none; border-radius: 0; background: none; padding: 0 14px; white-space: nowrap; }
  .views button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .views button:focus-visible { outline-offset: -3px; }
  label { display: flex; align-items: center; gap: 8px; }
  input { width: 84px; min-height: 38px; border-radius: 10px; }
  .bad { color: var(--bad); }
  .warn { margin: 0 0 14px; color: var(--warn); }
  .facts { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px; max-width: 900px; margin-bottom: 16px; }
  .facts button { display: grid; gap: 2px; padding: 12px 18px 14px; border-radius: 14px; background: var(--surface); text-align: left; color: var(--muted); }
  .facts strong { font-size: 32px; line-height: 1.1; font-weight: 700; color: var(--text); }
  .facts button[aria-pressed="true"] { border-color: var(--accent); background: var(--selected); }
  .summary { max-width: 900px; margin-bottom: 16px; }
  .ask { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 14px; }
  .text { margin-top: 12px; padding: 14px 20px; border: 1px solid var(--border); border-radius: 14px; background: var(--surface); overflow-wrap: anywhere; }
  .text :global(.md > :first-child) { margin-top: 0; }
  .text :global(.md > :last-child) { margin-bottom: 0; }
  .summary .warn, .summary .bad { margin: 10px 0 0; }
  .old { opacity: 0.55; }
  ol { max-width: 900px; margin: 0; padding: 0; list-style: none; border: 1px solid var(--border); border-radius: 14px; overflow: hidden; background: var(--surface); }
  li + li { border-top: 1px solid var(--border); }
  li button { display: grid; gap: 6px; width: 100%; padding: 13px 18px 14px; border: none; border-radius: 0; background: none; text-align: left; }
  li button:hover { background: var(--hover); }
  li button:focus-visible { outline-offset: -3px; }
  li .selected { background: var(--selected); }
  .top { display: flex; align-items: baseline; justify-content: space-between; gap: 16px; }
  .top strong { font-weight: 650; overflow-wrap: anywhere; }
  small { color: var(--muted); font-size: 13.5px; }
  .top small { flex: none; }
  .said { overflow-wrap: anywhere; }
  .what { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px; }
  .chip { padding: 1px 10px; border-radius: 999px; background: var(--code-bg); font-size: 13px; }
  .chip.done { background: var(--ok); color: var(--surface); font-weight: 600; }
  .chip.pushed { background: var(--selected); }
  .quiet { display: grid; justify-items: start; gap: 10px; margin-top: 28px; }
  .quiet ol { width: 100%; }
  .quiet h3 { margin: 0 6px; }
  .quiet h3 span { color: var(--muted); font-weight: 450; }
  .none { max-width: 60ch; margin: 0 6px; color: var(--muted); }
  @container (max-width: 620px) { .views { flex-wrap: wrap; } .facts { grid-template-columns: repeat(2, minmax(0, 1fr)); } .facts button { padding: 10px 12px; } .facts strong { font-size: 26px; } }
</style>
