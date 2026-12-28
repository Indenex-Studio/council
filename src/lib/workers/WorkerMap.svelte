<script lang="ts">
  import { onMount } from "svelte";
  import WorkerIcon from "./WorkerIcon.svelte";
  import type { WorkItem } from "./work";
  import { LINKS_PER_PAGE, placeLinks, taskLinks } from "./workerGraph";

  let { rows, stale, open }: { rows: WorkItem[]; stale: boolean; open: (id: string) => void } = $props();
  const id = $props.id();
  let root: HTMLElement;
  let width = $state(820);
  let mode = $state<"graph" | "list" | null>(null);
  const links = $derived(taskLinks(rows, stale));
  const compact = $derived(width <= 620);
  const graph = $derived(mode ? mode === "graph" : !compact && links.some(l => l.owner));
  onMount(() => {
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(([entry]) => width = entry.contentRect.width);
    observer.observe(root);
    return () => observer.disconnect();
  });

  let filtering = $state(false);
  let query = $state("");
  let kind = $state("");
  let page = $state(0);
  const matching = $derived.by(() => {
    const text = query.trim().toLowerCase();
    if (!kind && !text) return links;
    const matches = (t: WorkItem) => `T${t.number} ${t.title}`.toLowerCase().includes(text);
    return links.filter(l => (!kind || (kind === "cycle" ? l.task.cycle : l.kind === kind))
      && (!text || matches(l.task) || (l.owner && matches(l.owner))));
  });
  const last = $derived(Math.max(0, Math.ceil(matching.length / LINKS_PER_PAGE) - 1));
  const start = $derived(Math.min(page, last) * LINKS_PER_PAGE);
  const shown = $derived(matching.slice(start, start + LINKS_PER_PAGE));
  const cycle = $derived(shown.find(l => l.task.cycle));
  const diagram = $derived(graph && shown.length ? placeLinks(shown, width - 2) : null);
  const relations = { waiting: "waits for", dependency: "depends on", review: "reviews", isolated: "No links", unknown: "Dependencies unknown" };
  const legend = { dependency: "Dependency", waiting: "Waiting", review: "Review" };
  const status = (t: WorkItem) => stale || t.conflict ? "Unknown" : t.label;
  const description = (t: WorkItem) => `Open thread T${t.number} ${t.title}, ${status(t)}`;
  let focused = $state<string | null>(null);
  let hovered = $state<string | null>(null);
  const trace = $derived(focused ?? hovered);
  const related = $derived.by(() => {
    const ids = new Set([trace]);
    for (const { task, owner } of shown) {
      if (owner && (task.id === trace || owner.id === trace)) {
        ids.add(task.id);
        ids.add(owner.id);
      }
    }
    return ids;
  });
</script>

{#snippet filterButton()}
  <button class="filter" aria-expanded={filtering} onclick={() => {
    filtering = !filtering;
    if (!filtering) { query = kind = ""; page = 0; }
  }}>
    <WorkerIcon name="filter" size={16} />{filtering ? "Clear filters" : "Filter"}
  </button>
{/snippet}

{#snippet thread(t: WorkItem)}
  <button class="thread ghost" aria-label={description(t)} title={description(t)}
    onfocus={() => focused = t.id} onblur={() => focused = null}
    onpointerenter={() => hovered = t.id} onpointerleave={() => hovered = null}
    onclick={() => open(t.id)}>
    <span class="number">T{t.number}</span><span>{t.title}{#if t.conflict} · Unknown{/if}</span><WorkerIcon name="up" size={15} />
  </button>
{/snippet}

<section bind:this={root} aria-label="Task map">
  <div class="heading">
    <h2>Dependencies</h2>
    {#if graph && !compact && links.length}{@render filterButton()}{/if}
    <div class="modes" role="group" aria-label="Map view">
      <button aria-pressed={graph} onclick={() => mode = "graph"}><WorkerIcon name="map" size={16} /> Graph</button>
      <button aria-pressed={!graph} onclick={() => mode = "list"}><WorkerIcon name="list" size={16} /> List</button>
    </div>
  </div>

  {#if links.length}
    {#if !graph || compact}
      <div class="tools">
        <strong>{filtering ? "Filter links" : "All links"}</strong>
        {@render filterButton()}
      </div>
    {/if}
    {#if filtering}
      <div class="filters">
        <input type="search" aria-label="Search both ends of task links" placeholder="Search tasks or ID"
          bind:value={query} oninput={() => page = 0} />
        <select aria-label="Relationship" bind:value={kind} onchange={() => page = 0}>
          <option value="">All links</option>
          <option value="dependency">Dependencies</option>
          <option value="waiting">Waiting</option>
          <option value="review">Reviews</option>
          <option value="cycle">Tasks in cycles</option>
          <option value="isolated">No links</option>
          <option value="unknown">Dependencies unknown</option>
        </select>
      </div>
    {/if}
    {#if last || filtering}
      <div class="pager">
        <span role="status">{matching.length ? `${start + 1}–${start + shown.length} of ${matching.length}` : "No matches"}</span>
        {#if last}
          <button aria-label="Previous links" disabled={!start} onclick={() => page = Math.min(page, last) - 1}><WorkerIcon name="left" /></button>
          <button aria-label="Next links" disabled={page >= last} onclick={() => page++}><WorkerIcon name="right" /></button>
        {/if}
      </div>
    {/if}
  {/if}
  {#if stale}
    <p class="notice"><WorkerIcon name="unknown" />Last known links. Current status unknown.</p>
  {/if}
  {#if cycle}
    <div class="notice" role="status"><WorkerIcon name="warn" />
      <div><strong>Dependency cycle</strong>
        {#if cycle.owner?.cycle && cycle.owner !== cycle.task && cycle.owner.dependencies?.includes(cycle.task.id) && cycle.kind !== "review"}
          T{cycle.task.number} and T{cycle.owner.number} depend on each other.
        {:else}
          T{cycle.task.number} is part of a loop.
        {/if}
      </div>
    </div>
  {/if}

  {#if diagram}
    <div class="sheet" role="group" aria-label="Arrows point from a prerequisite to a dependent task, or from work to its reviewer">
      <div class="board" style:width="{diagram.width}px" style:height="{diagram.height}px">
        <svg aria-hidden="true" width={diagram.width} height={diagram.height}>
          <defs>
            {#each Object.keys(legend) as type}
              <marker id="{id}-{type}" markerWidth="10" markerHeight="10" markerUnits="userSpaceOnUse" refX="9" refY="5" orient="auto">
                <path class={type} d="M0,0.5 L9,5 L0,9.5" />
              </marker>
            {/each}
          </defs>
          {#each diagram.edges as edge}
            <path d={edge.path} class={edge.kind} class:traced={trace === edge.task.id || trace === edge.owner.id}
              marker-end="url(#{id}-{edge.kind})" />
          {/each}
        </svg>
        {#each diagram.nodes as [t, pos] (t.id)}
          {@const unknown = stale || t.conflict}
          <button class="node" class:near={related.has(t.id)}
            style:top="{pos.y}px" style:left="{pos.x}px" style:width="{diagram.card}px" style:height="{diagram.cardHeight}px"
            style:--tone={unknown ? "var(--warn)" : t.tone}
            aria-label={description(t)} title={description(t)}
            onfocus={() => focused = t.id} onblur={() => focused = null}
            onpointerenter={() => hovered = t.id} onpointerleave={() => hovered = null}
            onclick={() => open(t.id)}>
            <span class="meta"><span class="number">T{t.number}</span>
              <WorkerIcon name={unknown ? "unknown" : t.icon} size={15} /><span>{status(t)}</span>
            </span>
            <strong>{t.title}</strong>
          </button>
        {/each}
      </div>
    </div>
    <div class="legend">
      {#each Object.entries(legend) as [type, label]}<span class={type}>{label}</span>{/each}
    </div>
    <div class="tools"><h3>Task links</h3>
      <span class="counts">{diagram.edges.length} {diagram.edges.length === 1 ? "link" : "links"} · {diagram.nodes.size} {diagram.nodes.size === 1 ? "task" : "tasks"}</span>
    </div>
  {/if}
  {#if shown.length}
    <ul aria-label="Task links">
      {#each shown as link, i (JSON.stringify([link.task.id, link.kind === "review", link.owner?.id ?? i]))}
        <li class:near={trace === link.task.id || trace === link.owner?.id}>
          {@render thread(link.task)}
          <span class="relation {link.kind}">{relations[link.kind]}</span>
          {#if link.owner}
            {@render thread(link.owner)}
          {:else if link.kind !== "isolated" && link.kind !== "unknown"}
            <span class="missing">Task unavailable</span>
          {/if}
        </li>
      {/each}
    </ul>
  {:else if !links.length}
    <p class="muted">No tasks to map yet.</p>
  {/if}
</section>

<style>
  section { --line: color-mix(in srgb, var(--muted) 55%, var(--border)); }
  .heading, .modes, button, .tools, .filters, .pager, .legend, .meta, .notice { display: flex; align-items: center; gap: 8px; }
  .heading, .tools, .legend, .filters { flex-wrap: wrap; }
  .heading, .tools { justify-content: space-between; }
  h2, h3 { margin: 0; font-size: 1.25em; letter-spacing: -.02em; }
  h3 { font-size: 1.14em; }
  .heading { margin: 24px 0 20px; }
  .heading .filter { margin-left: auto; }
  .modes { gap: 2px; padding: 3px; background: var(--surface); border-radius: 10px; border: 1px solid var(--border); }
  button, input, select { font-size: .875em; border-radius: 8px; min-height: 38px; }
  .modes button { background: transparent; border: none; border-radius: 6px; min-height: 34px; }
  .modes button:hover, .thread:hover { background: var(--hover); }
  .modes button[aria-pressed="true"] { background: var(--accent); color: var(--accent-text); }
  button:focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; }
  .tools { margin: 0 0 10px; }
  .filters, .pager { margin: 0 0 12px; }
  input { flex: 2 1 12em; min-width: 0; background: var(--surface); border: 1px solid var(--border); padding: 6px 10px; }
  select { flex: 1 1 8em; min-width: 0; }
  .pager span, .counts { color: var(--muted); font-size: .813em; }
  .pager span { margin-right: auto; }
  .pager button { padding: 4px 8px; }
  .counts { margin-left: auto; }
  .notice { align-items: flex-start; padding: 12px 14px; border: 1px solid color-mix(in srgb, var(--warn) 45%, var(--border)); background: color-mix(in srgb, var(--warn) 14%, var(--bg)); border-radius: 12px; margin: 12px 0; font-size: .875em; }
  .notice strong { display: block; color: var(--warn); margin-bottom: 4px; }
  .notice :global(svg) { color: var(--warn); margin-top: 2px; }
  .sheet { overflow: auto; border: 1px solid var(--border); border-radius: 16px; background: radial-gradient(color-mix(in srgb, var(--muted) 14%, transparent) .75px, transparent 1px) 0 0/17px 17px var(--surface); }
  .board { margin: auto; position: relative; }
  path { stroke-width: 2; stroke: var(--line); fill: none; }
  path.traced { stroke-width: 3; }
  path.waiting { stroke: var(--bad); }
  path.review { stroke: var(--accent); }
  svg > path.waiting { stroke-dasharray: 4 4; }
  svg > path.review { stroke-dasharray: 10 5; }
  .node { position: absolute; border-radius: 11px; padding: 12px 14px; flex-direction: column; justify-content: center; align-items: stretch; font-size: 1em; text-align: left; background: var(--bg); }
  .node.near { border-color: var(--tone); box-shadow: 0 0 0 1px var(--tone); }
  .node:hover:not(:disabled) { background: color-mix(in srgb, var(--tone) 7%, var(--bg)); }
  .meta { color: var(--tone); gap: 5px; font-size: .82em; }
  .number { flex: none; font-family: var(--mono); color: var(--accent); }
  .meta .number { color: var(--muted); margin-right: auto; }
  .node strong, .meta span:last-child { overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
  .legend { margin: 15px 0 28px; justify-content: center; gap: 8px 24px; font-size: .8125em; color: var(--muted); }
  .legend span { display: flex; align-items: center; gap: 8px; }
  .legend span::before { content: ""; width: 28px; border-top: 2px solid var(--line); }
  .legend .waiting::before { border-top: 2px dashed var(--bad); }
  .legend .review::before { height: 2px; border: 0; background: repeating-linear-gradient(90deg, var(--accent) 0 10px, transparent 10px 15px); }
  ul { list-style: none; padding: 0; margin: 0; }
  li { display: grid; grid-template-columns: minmax(0, 1fr) 18% minmax(0, 1fr); align-items: center; padding: 3px 0; }
  li + li { border-top: 1px solid var(--border); }
  li.near { background: var(--hover); border-radius: 6px; }
  .thread { text-align: left; min-width: 0; padding: 4px 8px; gap: 10px; overflow-wrap: anywhere; }
  .thread :global(svg) { color: var(--muted); }
  .relation, .missing { color: var(--muted); font-size: .875em; padding: 0 6px; }
  .relation.waiting { color: var(--bad); }
  .relation.review { color: var(--accent); }
  .isolated, .unknown { grid-column: span 2; }
  @container workers (max-width: 620px) {
    h2 { font-size: 1.125em; }
    .heading { margin: 18px 0; }
    .modes button { min-height: 36px; padding-inline: 9px; }
    .legend { gap: 8px 14px; }
    .legend span::before { width: 18px; }
    li { grid-template-columns: minmax(0, 1fr); padding: 10px 0; }
    .thread { min-height: 42px; }
    .thread :global(svg) { margin-left: auto; }
    .relation { display: flex; align-items: center; gap: 22px; grid-column: auto; font-size: .8125em; padding-left: 24px; }
    .relation::before { content: ""; width: 8px; height: 8px; border: solid var(--muted); border-width: 0 0 1px 1px; border-radius: 0 0 0 3px; }
    .missing { padding-block: 8px; }
  }
</style>
