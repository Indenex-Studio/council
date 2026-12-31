<script lang="ts">
  // One card: where it is and why, who works on it, its docs, and what a person can change.
  import { onMount } from "svelte";
  import { api, type Project } from "../../lib/api.svelte";
  import { openGithub } from "../../lib/openOutside";
  import { CATEGORIES, LANES, ago, inCard, laneName, flat, stageOf, tagsOf, treeOf, wholeOf, type Category, type Lane, type Plan, type PlanCard } from "../../lib/design/plan";
  import type { Evidence } from "../../lib/design/types";
  import { openWorker } from "../../lib/threadLinks";

  let { card, plan, project, busy, now, change, move, begin, onclose, oncard, ondoc, onnewdoc, onboard }: {
    card: PlanCard; plan: Plan; project: Project; busy: boolean; now: number;
    change: (what: () => Promise<Plan>) => Promise<boolean>; move: (c: PlanCard, lane: Lane) => Promise<boolean>; begin: (number: number) => Promise<boolean>;
    onclose: () => void; oncard: (c: PlanCard) => void; ondoc: (id: string) => void; onnewdoc: () => void; onboard?: () => void;
  } = $props();
  let head = $state<HTMLElement>();
  onMount(() => head?.focus());

  const busyWorker = $derived(card.workers.filter(w => w.stage !== "done" && w.stage !== "finished").at(-1));
  const docs = $derived(plan.docs.filter(d => card.number !== null && d.cards.includes(card.number)));
  const moves = $derived(plan.log.filter(m => card.number !== null && m.number === card.number));
  const pulls = $derived([...new Set([...card.workers.flatMap(w => w.pr_url ?? []), ...(card.pulls ?? [])])]);
  const inner = $derived(inCard(plan.cards, card)), whole = $derived(wholeOf(plan.cards, card));
  let piece = $state("");
  async function split(e: SubmitEvent) {
    e.preventDefault();
    const title = piece.trim();
    if (title && await change(async () => (await api.designPlanAdd(project.id, { title, body: "", category: null, tags: [], under: card.number! })).plan)) piece = "";
  }
  // Merged is not released: only GitHub's published builds can say that.
  let seen = $state.raw<Evidence[]>([]);
  $effect(() => {
    const urls = pulls;
    if (!urls.length) { seen = []; return; }
    let gone = false;
    api.designEvidence(project.id, urls).then(e => { if (!gone) seen = e; }, () => { /* The links still open. */ });
    return () => { gone = true; };
  });
  const about = (url: string) => {
    const e = seen.find(x => x.url === url);
    if (!e || e.access !== "ok") return "";
    return e.state !== "merged" ? e.state ?? "" : e.release ? `merged, in build ${e.release.tag}` : e.release === null ? "merged, not in a published build yet" : "merged";
  };

  let asking = $state<"" | "now" | "done">("");
  async function start() { asking = "now"; asking = await begin(card.number!) ? "done" : ""; }

  // svelte-ignore state_referenced_locally
  let category = $state<Category | null>(card.category), tags = $state(card.tags.join(", ")), editing = $state(false);
  async function save(e: SubmitEvent) {
    e.preventDefault();
    if (await change(() => api.designPlanTag(project.id, card.id, category, tagsOf(tags)))) editing = false;
  }
  function edit() { category = card.category; tags = card.tags.join(", "); editing = true; }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<aside class="details" aria-label="Card" onkeydown={e => { if (e.key === "Escape") { e.stopPropagation(); onclose(); } }}>
  <div class="row"><span class="muted grow">{card.number ? "#" + card.number : card.kind === "draft" ? "Draft on GitHub" : "Not on GitHub yet"}</span>
    {#if card.url}<button class="ghost" onclick={() => openGithub(card.url!)}>Open on GitHub</button>{/if}
    <button class="ghost" onclick={onclose}>Close</button></div>
  <h2 bind:this={head} tabindex="-1">{card.title}</h2>
  <p class="where"><strong>{laneName(card.lane)}</strong>{#if card.column && card.column.toLowerCase() !== laneName(card.lane).toLowerCase()}<span class="muted">{` (“${card.column}” on GitHub)`}</span>{/if}{#if card.reason}<br />{card.reason}.{/if}</p>
  {#if whole}<p>In <button class="link" onclick={() => oncard(whole)}>#{whole.number} {whole.title}</button></p>{/if}
  {#if onboard}<button onclick={onboard}>Show on the board</button>{/if}
  {#if card.waiting}<p class="bad">{card.waiting}</p>{/if}
  {#if card.kind === "waiting"}<button disabled={busy} onclick={async () => { if (await change(() => api.designPlanDrop(project.id, card.id))) onclose(); }}>Don't add it</button>{#if card.number}<p class="muted small">Its issue #{card.number} stays on GitHub.</p>{/if}{/if}

  {#if card.kind !== "waiting"}
    <label class="move">Move to<select value={card.lane} disabled={busy} onchange={e => { const el = e.currentTarget; void move(card, el.value as Lane).then(ok => { if (!ok) el.value = card.lane ?? ""; }); }}>
      {#if !card.lane}<option value={null}>Not sorted</option>{/if}{#each LANES as l}<option value={l.id}>{l.name}</option>{/each}</select></label>
    {#if plan.auto}<p class="muted small">It stays where you put it until something new happens to the work.</p>{/if}
  {/if}

  {#if card.workers.length}<button class="primary" onclick={() => openWorker((busyWorker ?? card.workers.at(-1)!).id, project.id)}>Open its chat</button>{/if}
  {#if card.lane === "planned" && card.number && !card.workers.length}
    {#if asking === "done"}<p role="status">The coordinator was asked to start on it.</p>{:else}<button class="primary" disabled={!!asking} onclick={start}>Start work on it</button>{/if}
  {/if}

  {#if card.number}
    <label class="move">Part of<select value={card.part ?? ""} disabled={busy || !plan.parts.length} onchange={e => { const el = e.currentTarget; void change(() => api.designPlanFile(project.id, { number: card.number! }, el.value || null)).then(ok => { if (!ok) el.value = card.part ?? ""; }); }}>
      <option value="">{plan.parts.length ? "No part yet" : "The design tree has no parts yet"}</option>{#each flat(treeOf(plan)) as n (n.part.id)}<option value={n.part.id}>{"\u2003".repeat(n.path.length)}{n.part.title}</option>{/each}</select></label>
  {/if}

  {#if card.number && card.kind === "issue"}
    <h3>Cards in it{#if inner.length}<span class="muted">{` ${inner.filter(c => c.lane === "done").length} of ${inner.length} completed`}</span>{/if}</h3>
    {#if inner.length}<ul>{#each inner as c (c.id)}<li><button class="ghost line" onclick={() => oncard(c)}><span>{c.number ? `#${c.number} ` : ""}{c.title}</span><span class="muted">{laneName(c.lane)}</span></button></li>{/each}</ul>
      {#if plan.auto}<p class="muted small">Council completes this card when all of them are completed.</p>{/if}
    {:else}<p class="muted">None. Split it when pieces can be built on their own.</p>{/if}
    <form class="split" onsubmit={split}><input type="text" maxlength="200" bind:value={piece} aria-label="A card to put in it" placeholder="Add a card in it" autocomplete="off" /><button disabled={busy || !piece.trim()}>Add</button></form>
  {/if}

  <h3>Kind and tags</h3>
  {#if editing}
    <form onsubmit={save}>
      <select bind:value={category} aria-label="Kind"><option value={null}>No kind</option>{#each CATEGORIES as c}<option>{c}</option>{/each}</select>
      <input type="text" bind:value={tags} aria-label="Tags, separated by commas" placeholder="fishing, economy" />
      <div class="row"><button class="primary" disabled={busy}>Save</button><button type="button" onclick={() => (editing = false)}>Cancel</button></div>
    </form>
  {:else}
    <div class="row wrap"><span>{card.category ?? "No kind yet"}</span>{#each card.tags as t}<span class="tag">{t}</span>{/each}{#if card.number}<button class="ghost" onclick={edit}>Change</button>{/if}</div>
  {/if}

  {#if card.workers.length}
    <h3>Workers</h3>
    <ul>{#each card.workers as w (w.id)}<li><button class="ghost line" onclick={() => openWorker(w.id, project.id)}><span>T{w.number} · {w.title}</span><span class="muted">{stageOf(w.stage)[0]}</span></button></li>{/each}</ul>
  {/if}
  {#if pulls.length}
    <h3>Pull requests</h3>
    <ul>{#each pulls as url}<li><button class="ghost line" onclick={() => openGithub(url)}><span>#{url.split("/").at(-1)}</span><span class="muted">{about(url)}</span></button></li>{/each}</ul>
  {/if}
  <h3>Design docs</h3>
  {#if docs.length}<ul>{#each docs as d (d.id)}<li><button class="ghost line" onclick={() => ondoc(d.id)}><span>{d.title}</span><span class:warn={d.behind !== null} class="muted">{d.behind !== null ? "To be checked" : "Up to date"}</span></button></li>{/each}</ul>
  {:else}<p class="muted">None yet. The coordinator writes one when the work needs it.</p>{/if}
  {#if card.number}<button onclick={onnewdoc}>Write one yourself</button>{/if}
  {#if moves.length}
    <h3>What happened</h3>
    <ol>{#each moves as m (m.id)}<li>{m.text}{#if m.why}<br />{m.why}{/if}<br /><span class="muted small">{m.by}, {ago(m.at, now)}</span></li>{/each}</ol>
  {/if}
</aside>

<style>
  .details { position: sticky; top: 0; max-height: calc(100vh - 190px); overflow: auto; padding: 14px 18px 22px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); }
  button, select, input[type="text"] { min-height: 38px; border-radius: 10px; }
  .row { display: flex; align-items: center; gap: 8px; }
  .wrap { flex-wrap: wrap; }
  .grow { flex: 1; }
  h2 { font-size: 19px; line-height: 1.35; margin: 6px 0; overflow-wrap: anywhere; outline: none; }
  h3 { font-size: 14px; margin: 20px 0 6px; font-weight: 650; }
  p { margin: 4px 0; }
  .move select { min-width: 0; }
  .move { display: flex; align-items: center; gap: 10px; margin-top: 10px; white-space: nowrap; }
  ul, ol { list-style: none; margin: 0; padding: 0; }
  ol { display: grid; gap: 10px; font-size: 14px; }
  .line { width: 100%; display: flex; justify-content: space-between; gap: 12px; text-align: left; padding: 4px 8px; margin: 0 -8px; width: calc(100% + 16px); }
  .line span:first-child { overflow-wrap: anywhere; min-width: 0; }
  .line span:last-child { font-size: 13.5px; text-align: right; }
  .tag { padding: 0 9px; border-radius: 999px; background: var(--code-bg); font-size: 13px; }
  form { display: grid; gap: 8px; }
  .split { grid-template-columns: minmax(0, 1fr) auto; margin-top: 6px; }
  .link { min-height: 0; padding: 0; border: 0; background: none; color: inherit; font: inherit; text-align: left; text-decoration: underline; cursor: pointer; }
  .warn { color: var(--warn); }
  .bad { color: var(--bad); }
</style>
