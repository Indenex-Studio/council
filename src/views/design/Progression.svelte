<script lang="ts">
  // Professions: which recipes a rank opens, what has to be made first, and what a rank changes.
  import { ask } from "../../lib/ask";
  import { tick } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { DesignRecord, Entry } from "../../lib/design/types";
  import { bands, buildIndex, byRank, chain, columnsTo, ingredients, isNone, layout, matches, readFilters, sorted, treeLinks, NO_PROFESSION, type Filters } from "../../lib/design/progression";
  import Graph, { type GraphLink, type GraphNode } from "../../lib/design/Graph.svelte";
  import ProgressionTree from "./ProgressionTree.svelte";
  import ProgressionDetails from "./ProgressionDetails.svelte";
  import ProgressionRanks from "./ProgressionRanks.svelte";
  import ProgressionWhatIf from "./ProgressionWhatIf.svelte";

  let { studio, project }: { studio: Studio; project: Project } = $props();
  const VERSION = 1, PAGE = 60;
  const snapshot = $derived(studio.snapshot);
  const ix = $derived(buildIndex(snapshot ?? { records: [], edges: [] }));
  const ranks = $derived(snapshot?.ranks ?? []);

  // svelte-ignore state_referenced_locally
  let raw = $state.raw<unknown>(studio.recall<unknown>("progression", null));
  const f = $derived(readFilters(raw, ix));
  const set = (change: Partial<Filters>) => { raw = { ...f, ...change }; studio.remember("progression", raw); };
  let combine = $state(false);
  let open = $state.raw<Record<string, number>>({});
  let page = $state(PAGE);

  // ---- professions
  const label = (name: string) => name || "Profession not stated";
  function choose(name: string, add: boolean) {
    const has = f.professions.includes(name);
    const next = !add ? [name] : has ? f.professions.filter(p => p !== name) : [...f.professions, name];
    if (next.length) set({ professions: next });
    page = PAGE;
  }
  const names = $derived(f.professions.map(label).join(", ").replace(/, ([^,]*)$/, " and $1"));
  const all = $derived(ix.professions.filter(p => f.professions.includes(p.name)).flatMap(p => p.recipes).sort(byRank));
  const found = $derived(f.q.trim() ? all.filter(r => matches(r, f.q)) : all);

  // ---- the chosen recipe
  const subject = $derived(studio.place.subject ?? null);
  const chosen = $derived(subject && ix.ids.has(subject) ? subject : null);
  const up = $derived(chosen ? chain(ix, chosen, true) : null);
  const down = $derived(chosen ? chain(ix, chosen, false) : null);
  const lit = $derived(new Set([...(up?.steps.keys() ?? []), ...(down?.steps.keys() ?? [])]));
  // Something else can open this tab at a recipe or a profession.
  $effect(() => {
    if (!subject) return;
    const profession = chosen ? ix.professionOf.get(chosen)! : ix.professions.find(p => p.id === subject)?.name;
    if (profession !== undefined && !f.professions.includes(profession)) set({ professions: chosen ? [...f.professions, profession] : [profession] });
  });
  let root: HTMLElement;
  let details = $state<HTMLElement>();
  async function select(id: string | null) {
    // The studio scrolls to the top for a new subject. Here the reader stays where they are.
    let scroller = root.parentElement;
    while (scroller && !(scroller.scrollHeight > scroller.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(scroller).overflowY))) scroller = scroller.parentElement;
    const top = scroller?.scrollTop ?? 0;
    studio.go({ tab: "progression", subject: id });
    await tick(); await tick();
    await new Promise(done => setTimeout(done));
    if (!scroller) return;
    scroller.scrollTop = top;
    // Show the start of the details, and leave the tree above them in sight.
    const seen = scroller.getBoundingClientRect(), rect = details?.getBoundingClientRect();
    if (id && rect && (rect.top > seen.top + seen.height * 0.72 || rect.bottom < seen.top + 60)) scroller.scrollTop = top + rect.top - seen.top - seen.height * 0.55;
  }

  // ---- tree
  const spans = $derived(bands(ranks, all));
  const shown = $derived.by((): DesignRecord[] => {
    if (!chosen || !f.q.trim()) return found;
    // While searching, the chosen recipe keeps its chain.
    const inside = new Set(found.map(r => r.id));
    return [...found, ...all.filter(r => lit.has(r.id) && !inside.has(r.id))].sort(byRank);
  });
  const tree = $derived(f.view === "tree" ? layout(ix, shown, spans, open, lit) : null);
  const links = $derived(tree ? treeLinks(ix, tree.nodes) : []);

  // The way to the chosen recipe through every profession, which the tree doesn't show if they aren't chosen.
  const path = $derived.by(() => {
    if (!chosen || !up || up.steps.size < 2) return null;
    const near = [...up.steps.keys()].slice(0, 40), inside = new Set(near), column = columnsTo(ix, chosen, near, up.links), rows = new Map<number, number>();
    const nodes: GraphNode[] = near.sort((a, b) => byRank(ix.records.get(a)!, ix.records.get(b)!)).map(id => {
      const r = ix.records.get(id)!;
      const at = column.get(id)!, row = rows.get(at) ?? 0;
      rows.set(at, row + 1);
      return { id, title: r.title, note: `${label(ix.professionOf.get(id)!)}${r.rank === undefined ? "" : `, rank ${r.rank}`}`, column: at,
        // Half a row of offset lets a line that skips a column pass between its boxes.
        row: row + at % 2 / 2, tone: id === chosen ? "main" : "plain" };
    });
    const lines: GraphLink[] = up.links.filter(l => inside.has(l.from) && inside.has(l.to)).map(l => ({ from: l.from, to: l.to, dashed: l.basis !== "source" }));
    return { nodes, lines, cut: up.cut || up.steps.size > near.length, unsure: lines.some(l => l.dashed) };
  });
  const parts = $derived(chosen ? ingredients(ix, chosen) : []);
  const rankRow = (rank: number | null) => rank === null ? null : sorted(ranks).filter(r => r.rank <= rank).at(-1) ?? null;

  // ---- presets
  const presets = $derived((studio.entries("preset") as Entry<"preset">[]).filter(e => e.data.tool === "progression" && e.data.version === VERSION).sort((a, b) => a.data.name.localeCompare(b.data.name)));
  let preset = $state("");
  let naming = $state(false);
  let name = $state("");
  let failed = $state<string | null>(null);
  async function savePreset(e: SubmitEvent) {
    e.preventDefault();
    const wanted = name.trim();
    if (!wanted) return;
    try {
      const same = presets.find(p => p.data.name === wanted);
      const saved = await studio.save("preset", null, { name: wanted, tool: "progression", version: VERSION, value: f }, same?.id);
      preset = saved.id; naming = false; name = ""; failed = null;
    } catch (error) { failed = String(error); }
  }
  async function removePreset() {
    const gone = presets.find(p => p.id === preset);
    if (!gone || !await ask(`Delete the preset “${gone.data.name}”?`, { ok: "Delete", detail: "This can't be undone.", danger: true })) return;
    try { await studio.remove(gone.id); if (preset === gone.id) preset = ""; failed = null; } catch (error) { failed = String(error); }
  }
  function usePreset(id: string) {
    preset = id;
    const p = presets.find(x => x.id === id);
    if (p) { set(readFilters(p.data.value, ix)); page = PAGE; }
  }
</script>

<div class="progression" bind:this={root}>
  <h1>Progression</h1>
  {#if !ix.recipes.length}
    <p class="lead muted">The design files of {project.name} have no recipes that belong to a profession. Once they name recipes with a profession and a rank, their paths appear here.</p>
  {:else}
    <p class="lead muted">Which recipes a rank opens, and what has to be made first.</p>
    <div class="chips" role="group" aria-label="Professions">
      {#each ix.professions as p (p.name)}
        <button aria-pressed={f.professions.includes(p.name)} onclick={e => choose(p.name, combine || e.ctrlKey || e.metaKey)}>{label(p.name)}<span>{p.recipes.length}</span></button>
      {/each}
      {#if ix.professions.length > 1}<label class="combine"><input type="checkbox" bind:checked={combine} /> Combine several</label>{/if}
    </div>
    <div class="bar">
      <input class="search" type="search" placeholder="Search in {names}" aria-label="Search recipes" value={f.q} oninput={e => { set({ q: e.currentTarget.value }); page = PAGE; }} />
      <div class="switch" role="group" aria-label="Show as">
        <button aria-pressed={f.view === "tree"} onclick={() => set({ view: "tree" })}>Tree</button>
        <button aria-pressed={f.view === "list"} onclick={() => set({ view: "list" })}>List</button>
      </div>
      {#if naming}
        <form onsubmit={savePreset}>
          <!-- svelte-ignore a11y_autofocus -->
          <input type="text" bind:value={name} placeholder="Name" aria-label="Name of the preset" maxlength="80" autofocus onkeydown={e => { if (e.key === "Escape") naming = false; }} />
          <button class="primary" disabled={!name.trim()}>Save</button><button type="button" class="ghost" onclick={() => (naming = false)}>Cancel</button>
        </form>
      {:else}
        {#if presets.length}
          <select aria-label="Saved presets" value={preset} onchange={e => usePreset(e.currentTarget.value)}><option value="">Presets</option>{#each presets as p (p.id)}<option value={p.id}>{p.data.name}</option>{/each}</select>
          {#if preset}<button class="ghost" onclick={removePreset}>Delete preset</button>{/if}
        {/if}
        <button class="ghost" onclick={() => { naming = true; name = presets.find(p => p.id === preset)?.data.name ?? ""; }}>Save as preset</button>
      {/if}
    </div>
    {#if failed}<div class="error-box" role="alert">{failed}</div>{/if}
    <p class="muted count" role="status">{f.q.trim() ? `${found.length} of ${all.length} recipes in ${names}` : `${all.length} ${all.length === 1 ? "recipe" : "recipes"} in ${names}`}</p>

    <div class="split" class:with={!!chosen}>
      <div class="main">
        {#if !shown.length}
          <p class="muted">{f.q.trim() ? "No recipe here matches the search." : `The files have no recipes for ${names}.`}</p>
        {:else if tree}
          <ProgressionTree {tree} {links} {lit} {chosen} label="Recipes of {names} by rank" onselect={id => void select(id === chosen ? null : id)}
            onmore={g => (open = { ...open, [g]: (open[g] ?? 0) + 1 })} onless={g => (open = { ...open, [g]: 0 })} />
          <p class="muted small key">Ranks rise from left to right. A line leads from a recipe to what can be made with it, which stands further right within the same ranks.{#if links.some(l => l.basis !== "source")}{" "}Dashed lines aren't confirmed.{/if}{#if shown.some(r => r.state === "proposal")}{" "}A dashed box is a proposal.{/if}</p>
        {:else}
          <ul class="list">
            {#each shown.slice(0, page) as r (r.id)}
              <li><button aria-current={chosen === r.id ? "true" : undefined} class:lit={lit.has(r.id)} onclick={() => void select(r.id === chosen ? null : r.id)}>
                <span class="rank">{r.rank ?? "?"}</span>
                <span class="what"><strong>{r.title}</strong><span>{[f.professions.length > 1 && label(ix.professionOf.get(r.id) ?? NO_PROFESSION), r.station && !isNone(r.station) && r.station, r.tool && !isNone(r.tool) && r.tool, r.needs?.length && r.needs.map(n => `${n.count} ${n.name}`).join(", ")].filter(Boolean).join(" · ")}</span></span>
              </button></li>
            {/each}
          </ul>
          {#if shown.length > page}<button onclick={() => (page += PAGE * 2)}>Show more, {shown.length - page} left</button>{/if}
        {/if}
      </div>
      {#if chosen && up && down}
        <div class="details" bind:this={details}>
          <ProgressionDetails {studio} {ix} id={chosen} {up} {down} professions={f.professions} onselect={id => void select(id)} onadd={p => set({ professions: [...f.professions, p] })} onclose={() => void select(null)} />
        </div>
      {/if}
    </div>

    {#if path && chosen}
      <h2>The whole way to {studio.title(chosen)}</h2>
      <p class="muted">Every recipe that can come before it, in all professions. If two recipes make the same part, one is enough.{#if path.unsure}{" "}Dashed lines aren't confirmed.{/if}{#if path.cut}{" "}Only the nearest {path.nodes.length} are shown.{/if}</p>
      <div class="path"><Graph nodes={path.nodes} links={path.lines} selected={chosen} label="Recipes that come before {studio.title(chosen)}" onselect={id => void select(id)} /></div>
    {/if}

    {#if ranks.length}
      <ProgressionRanks {ranks} recipes={all} {names} rank={f.rank} compare={f.compare} onrank={rank => set({ rank })} oncompare={compare => set({ compare })} onselect={id => void select(id)} />
    {:else}
      <h2>What a rank changes</h2>
      <p class="muted">The design files have no rank values. Best quality, time, effort and batches per rank are therefore unknown.</p>
    {/if}
    {#if chosen && parts.length}
      {#key chosen + studio.snapshot?.revision}<ProgressionWhatIf record={ix.records.get(chosen)!} {parts} row={rankRow(f.rank)} compare={rankRow(f.compare)} />{/key}
    {:else if ranks.length}<p class="muted hint">Choose a recipe above to try how its materials affect quality.</p>{/if}
  {/if}
</div>

<style>
  .progression { container: progression / inline-size; font-size: 14.5px; }
  h1 { font-size: 24px; margin: 0; }
  h2 { font-size: 19px; margin: 40px 0 4px; overflow-wrap: anywhere; }
  .lead { margin: 4px 0 20px; font-size: 15px; max-width: 68ch; }
  .chips { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .chips button { border-radius: 12px; min-height: 36px; padding: 0 14px; }
  .chips button span { margin-left: 8px; color: var(--muted); font-size: 13px; }
  .chips button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); border-color: var(--nav-active); }
  .chips button[aria-pressed="true"] span { color: inherit; }
  .combine { display: flex; align-items: center; gap: 7px; margin-left: 6px; min-height: 36px; }
  .combine input { accent-color: var(--accent); }
  .bar { display: flex; flex-wrap: wrap; gap: 10px; align-items: center; margin-top: 18px; }
  .bar button, .bar select, .bar input { min-height: 36px; }
  .search { flex: 1 1 240px; max-width: 420px; min-width: 0; background: var(--surface); border: 1px solid var(--border); border-radius: 10px; padding: 6px 12px; }
  .bar select { width: auto; max-width: 200px; }
  .switch { display: flex; }
  .switch button { border-radius: 10px 0 0 10px; }
  .switch button + button { border-radius: 0 10px 10px 0; border-left: none; }
  .switch button[aria-pressed="true"] { background: var(--selected); font-weight: 600; }
  form { display: flex; gap: 6px; }
  .count { margin: 14px 0 10px; }
  .error-box { margin-top: 10px; }
  .split { display: grid; grid-template-columns: minmax(0, 1fr); gap: 18px; align-items: start; }
  .details { min-width: 0; }
  .key { margin: 8px 2px 0; }
  .list { list-style: none; margin: 0 0 12px; padding: 0; }
  .list button { width: 100%; display: grid; grid-template-columns: 40px minmax(0, 1fr); gap: 10px; align-items: baseline; text-align: left; border: none; border-bottom: 1px solid var(--border); border-radius: 0; background: none; padding: 11px 8px; }
  .list button.lit { box-shadow: inset 3px 0 var(--accent); }
  .list button[aria-current] { background: var(--selected); }
  .rank { font-variant-numeric: tabular-nums; color: var(--muted); }
  .what { display: grid; gap: 2px; overflow-wrap: anywhere; }
  .what > span { color: var(--muted); font-size: 13.5px; }
  .path { background: var(--surface); border: 1px solid var(--border); border-radius: 14px; margin-top: 12px; max-height: 480px; overflow: auto; }
  .hint { margin-top: 32px; }
  @container progression (max-width: 779px) { .split.with .main { --tree-height: 44vh; } }
  @container progression (min-width: 780px) {
    .split.with { grid-template-columns: minmax(0, 1fr) 340px; }
    .split.with .details { max-height: min(68vh, 680px); overflow: auto; border-radius: 14px; border-bottom: 1px solid var(--border); }
  }
</style>
