<script lang="ts">
  import { api, type OrchestrationDashboard } from "../api.svelte";
  import { replyTime } from "../replyTime";
  import { ago, STAGE_LABEL } from "../dashboardLayout";
  import { categories, type WorkItem } from "./work";
  import type { WorkerIconName } from "./icons";
  import WorkerIcon from "./WorkerIcon.svelte";
  import QueueTools from "./QueueTools.svelte";

  let { rows, byId, dashboard, stale, monitor, open, reload }: {
    rows: WorkItem[]; byId: Map<string, WorkItem>; dashboard: OrchestrationDashboard | null;
    stale: boolean; monitor: boolean; open: (id: string) => void; reload: () => Promise<void>;
  } = $props();

  const PAGE = 12;
  let query = $state("");
  let scope = $state("Active");
  let role = $state("");
  let stateFilter = $state("");
  let filtering = $state(false);
  let offset = $state(0);
  let expanded = $state<string | null>(null);
  let dependencyPage = $state(0);
  let busy = $state(false);
  let message = $state("");
  const today = $derived(new Date(dashboard?.generated_at ?? Date.now()).toDateString());
  const stats = $derived(Object.entries(categories).map(([key, [label, tone]]) => ({
    icon: key as WorkerIconName, label, tone, count: rows.filter(w => !w.archived && w.icon === key).length,
  })));
  /** The tile that counts it. One that has gone quiet counts as Unknown. */
  const tile = (w: WorkItem) => w.icon in categories ? categories[w.icon as keyof typeof categories][0] : null;
  const states = $derived([...new Set(rows.map(w => w.label).concat(stateFilter ? [stateFilter] : []))].sort());
  const priorities = ["Needs you", "Failed", "Stopped", "Blocked", "On hold", "Unknown", "Gone quiet", "Waiting", "Starting", "Running"];
  const rank = (w: WorkItem) => {
    if (monitor && w.icon === "unknown") return -1;
    const at = priorities.indexOf(w.label);
    return at < 0 ? priorities.length : at;
  };
  const sorted = $derived([...rows].sort((a, b) => rank(a) - rank(b) || (b.updated ?? 0) - (a.updated ?? 0) || a.number - b.number));
  const results = $derived.by(() => {
    const q = query.trim().toLowerCase();
    return sorted.filter(w =>
      (scope === "Archived" ? w.archived : !w.archived && (scope === "All tasks" || !w.finished))
      && (!role || w.role === role) && (!stateFilter || w.label === stateFilter || tile(w) === stateFilter)
      && (!q || ["T" + w.number, w.title, w.role, w.device, w.label, w.detail, w.branch, w.account, w.backend]
        .some(field => field?.toLowerCase().includes(q))));
  });
  const first = $derived(Math.min(offset, Math.max(0, Math.floor((results.length - 1) / PAGE) * PAGE)));
  const page = $derived(results.slice(first, first + PAGE));
  function reset() {
    expanded = null;
    offset = dependencyPage = 0;
  }
  function toggle(w: WorkItem) {
    expanded = expanded === w.id ? null : w.id;
    dependencyPage = 0;
  }
  function clear() {
    reset();
    query = stateFilter = role = "";
    scope = "Active";
    filtering = false;
  }
  const openWeb = (session: string) => void api.openClaudeCloud(session).catch(e => (message = String(e)));
  async function restore(ids: string[]) {
    if (busy || stale || !dashboard || !ids.length) return;
    busy = true;
    try {
      const n = await api.orchestrationRestore(dashboard.project_id, ids);
      message = "Restored " + n + (n === 1 ? " task." : " tasks.");
      await reload();
    } catch (e) {
      message = String(e);
    } finally {
      busy = false;
    }
  }
</script>

{#snippet stamp(at: number | null)}
  {@const date = replyTime(at, today)}
  {#if date}<time title={date.full} datetime={date.iso}>{date.short}</time>{:else}Unknown{/if}
{/snippet}
{#snippet badge(w: WorkItem)}
  {@const confirmed = monitor && w.icon === "run"}
  <span class="row status" style:color={w.tone}>
    <WorkerIcon name={confirmed ? "done" : w.icon} size={17} />{confirmed ? "Confirmed" : w.label}
  </span>
{/snippet}
{#snippet meta(w: WorkItem)}
  <span class="row meta">{w.role} ·
    {#if w.device !== "Device unknown"}<WorkerIcon name={w.cloud ? "cloud" : "desktop"} size={15} />{/if}
    {w.device}
  </span>
{/snippet}
{#snippet roles()}
  <select aria-label="Role" bind:value={role} onchange={reset}>
    <option value="">All roles</option><option>Worker</option><option>Reviewer</option>
  </select>
{/snippet}
{#snippet scopes()}
  <select aria-label="Task scope" bind:value={scope} onchange={reset}>
    <option>Active</option><option>All tasks</option><option>Archived</option>
  </select>
{/snippet}

{#if !monitor && dashboard && !stale}
  <div class="summary" role="group" aria-label="Filter project tasks by status">
    {#each stats as stat}
      <button class="metric ghost" aria-pressed={stateFilter === stat.label} onclick={() => {
        reset();
        scope = "All tasks";
        role = "";
        query = "";
        stateFilter = stateFilter === stat.label ? "" : stat.label;
        filtering = !!stateFilter;
      }}>
        <span class="token" style:--tone={stat.tone}><WorkerIcon name={stat.icon} size={21} /></span>
        <strong>{stat.count}</strong><span>{stat.label}</span>
      </button>
    {/each}
  </div>
{/if}
<div class="row tools">
  <h2 class="grow">{monitor ? "Worker activity" : "Work queue"}</h2>
  <label class="row search">
    <WorkerIcon name="search" size={17} />
    <input type="search" aria-label="Search workers and tasks" placeholder={monitor ? "Search workers or ID" : "Search tasks or ID"} bind:value={query} oninput={reset} />
  </label>
  {#if monitor}{@render roles()}{:else}{@render scopes()}{/if}
  <button class="row filter" aria-label="Filter tasks" aria-expanded={filtering} onclick={() => filtering = !filtering}>
    <WorkerIcon name="filter" /><span>Filter</span>
  </button>
</div>
{#if filtering}
  <div class="row filters">
    {#if monitor}{@render scopes()}{:else}{@render roles()}{/if}
    <select aria-label="State" bind:value={stateFilter} onchange={reset}>
      <option value="">All states</option>
      {#each states as label}<option>{label}</option>{/each}
    </select>
    <button class="ghost" onclick={clear}>Reset</button>
  </div>
{:else if stateFilter || (monitor ? scope !== "Active" : role)}
  <button class="ghost" onclick={clear}>Clear filters · {stateFilter} {monitor ? scope : role}</button>
{/if}
{#if !monitor && scope === "Archived" && dashboard && results.length}
  <button disabled={busy || stale} onclick={() => restore(results.map(w => w.id))}>Restore all matching ({results.length})</button>
{/if}
{#if message}<p role="status">{message}</p>{/if}

{#if !monitor && results.length}
  <div class="grid headings" aria-hidden="true"><span>Task</span><span>State</span><span>Details</span><span>Updated</span></div>
{/if}
{#each page as w (w.id)}
  {@const shown = expanded === w.id}
  <article class:monitor class:shown style:--tone={w.tone}>
    <button class="ghost entry" class:grid={!monitor} aria-expanded={shown} onclick={() => toggle(w)}>
      {#if monitor}<span class="token"><WorkerIcon name={w.detail === "Stream disconnected" ? "lost" : w.icon} size={22} /></span>{/if}
      <span class="identity">
        <span class="num">T{w.number}</span><strong>{w.title}</strong>
        {@render meta(w)}
      </span>
      {@render badge(w)}
      <span class="extra">{w.detail || w.activity || "—"}</span>
      {#if !monitor}<span class="updated">{@render stamp(w.updated)}</span>{/if}
      <span class="chevron"><WorkerIcon name={shown ? "down" : "right"} size={17} /></span>
      {#if monitor && !shown}
        <span class="event muted">Last confirmed event <b>{@render stamp(w.eventAt)}</b></span>
      {/if}
    </button>
    {#if shown}
      {@const related = w.reviewOf ? [w.reviewOf, ...w.blockers] : w.blockers}
      {@const offset = Math.min(dependencyPage, Math.max(0, Math.floor((related.length - 1) / 5) * 5))}
      <div class="expanded">
        {#if w.cycle}<strong class="warning">Dependency cycle</strong>{/if}
        {#each related.slice(offset, offset + 5) as id}
          {@const owner = byId.get(id)}
          <div class="row trace">
            <WorkerIcon name="bend" size={17} />{w.reviewOf === id ? "Reviews" : "Depends on"}
            {#if owner}
              <button class="ghost row link" onclick={() => open(owner.id)}>
                <span class="num">T{owner.number}</span>{owner.title}<WorkerIcon name="up" size={16} />
              </button>
              {@render badge(owner)}
            {:else}
              <span>Task unavailable</span>
            {/if}
          </div>
        {/each}
        {#if related.length > 5}
          <div class="row">
            <button disabled={!offset} onclick={() => dependencyPage = offset - 5}>Previous</button>
            <span>{offset + 1}–{Math.min(offset + 5, related.length)} of {related.length}</span>
            <button disabled={offset + 5 >= related.length} onclick={() => dependencyPage = offset + 5}>Next</button>
          </div>
        {/if}
        <div class="evidence">
          <div class="row"><WorkerIcon name="time" size={16} />Last confirmed event <b>{@render stamp(w.eventAt)}</b></div>
          {#if w.activity}<p>{w.webSession ? "Last check-in" : "Last activity"} · {w.activity}</p>{/if}
          {#if w.hold}<p>Hold · {w.hold}</p>
          {:else if !w.task || w.task.queue_phase === "uncertain"}<p>Hold status unknown</p>{/if}
          {#if w.dependencies === null}<p>Dependencies unknown</p>{/if}
          {#if w.task}
            {@const task = w.task}
            {#if task.stage !== "running" && task.stage !== "reviewing" && !w.undelivered}
              <p>{STAGE_LABEL[task.stage]}{task.ready_since ? " · " + ago(Date.now() - task.ready_since) : ""}</p>
            {/if}
            {#if task.untracked}<p>Untracked · {task.untracked}</p>{/if}
            {#if task.reviews_passed || task.reviews_failed}
              <p>Reviews · {task.reviews_passed} passed · {task.reviews_failed} failed</p>
            {/if}
            {#if task.latest_review?.summary}<p>Last review · {task.latest_review.summary}</p>{/if}
            {#if task.attempts}<p>Retries · {task.attempts}</p>{/if}
          {/if}
        </div>
        <div class="row actions">
          <span>{w.backend}{w.account ? " · " + w.account : ""}</span>
          {#if w.branch}<span class="row branch"><WorkerIcon name="branch" size={15} />{w.branch}</span>{/if}
          <div class="grow"></div>
          {#if !monitor && w.archived && dashboard}
            <button disabled={busy || stale} onclick={() => restore([w.id])}>Restore</button>
          {/if}
          {#if w.webSession}<button class="ghost row link" onclick={() => openWeb(w.webSession!)}>Open on Claude <WorkerIcon name="up" size={17} /></button>{/if}
          <button class="ghost row link" onclick={() => open(w.id)}>Open thread <WorkerIcon name="up" size={17} /></button>
        </div>
      </div>
    {/if}
  </article>
{:else}
  <p class="muted">{rows.length ? "No tasks match these filters." : "No workers in this project yet."}</p>
  {#if rows.length}<button onclick={clear}>Reset filters</button>{/if}
{/each}
{#if results.length}
  <div class="row pager">
    <span class="muted grow" aria-live="polite">{first + 1}–{first + page.length} of {results.length} tasks</span>
    {#if results.length > PAGE}
      <button aria-label="Previous page" disabled={!first} onclick={() => offset = first - PAGE}><WorkerIcon name="left" /></button>
      <button aria-label="Next page" disabled={first + PAGE >= results.length} onclick={() => offset = first + PAGE}><WorkerIcon name="right" /></button>
    {/if}
  </div>
{/if}
{#if !monitor && dashboard}
  <QueueTools data={dashboard} {byId} {stale} {reload} {open} />
{/if}

<style>
  .summary { display: flex; align-items: center; padding: 15px 0; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; margin: 20px 0 23px; }
  .metric { display: grid; grid-template-columns: auto auto; gap: 0 12px; flex: 1; justify-content: center; text-align: left; color: var(--muted); font-size: .8125em; padding: 4px; min-width: 0; }
  .metric + .metric { border-left: 1px solid var(--border); border-radius: 0; }
  .metric strong { font-size: 1.7em; line-height: 1.2; color: var(--text); }
  .metric[aria-pressed=true], .filter[aria-expanded=true] { background: var(--selected); }
  .token { grid-row: span 2; align-self: center; display: grid; place-items: center; color: var(--tone); background: color-mix(in srgb,var(--tone) 12%,var(--bg)); width: 40px; height: 40px; border-radius: 50%; }
  h2 { font-size: 1.3em; letter-spacing: -.02em; margin: 0; }
  .tools, .filters, .trace, .actions, .evidence .row { flex-wrap: wrap; }
  .tools { margin: 23px 0 14px; }
  .filters { margin-bottom: 14px; }
  .search, select, .filter, .filters button { padding: 0 12px; border-radius: 9px; height: 40px; font-size: .875em; background: var(--bg); }
  .search { color: var(--muted); border: 1px solid var(--border); min-width: 0; width: 222px; }
  input { min-width: 0; width: 100%; border: none; background: transparent; }
  input::placeholder { color: var(--muted); opacity: 1; }
  select { width: auto; max-width: 100%; }
  .grid { display: grid; grid-template-columns: minmax(0,2.2fr) minmax(0,1fr) minmax(0,1.5fr) minmax(0,.7fr) 18px; gap: 10px; align-items: center; }
  .headings { font-size: .75em; text-transform: uppercase; letter-spacing: .075em; font-weight: 630; color: var(--muted); padding-block: 6px; border-bottom: 1px solid var(--border); }
  .headings span:last-child, .updated { text-align: right; }
  article { border-bottom: 1px solid var(--border); }
  .entry { width: 100%; text-align: left; padding: 12px 0; border: 0; line-height: 1.55; overflow-wrap: anywhere; }
  .identity { display: grid; grid-template-columns: auto minmax(0,1fr); gap: 2px 12px; }
  .identity strong, .extra { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .shown .identity strong, .shown .extra { display: block; }
  .num { font: 620 .875em/1.8 var(--mono); color: var(--accent); }
  .status { font-size: .875em; font-weight: 610; gap: 6px; }
  .meta, .event, .actions { font-size: .8125em; color: var(--muted); }
  .meta { grid-column: 2; flex-wrap: wrap; gap: 5px; }
  .extra, .updated { font-size: .85em; color: var(--muted); }
  .chevron { color: var(--muted); }
  .monitor { padding: 0 20px; }
  .monitor.shown { margin: 12px auto 5px; border: 1px solid var(--border); border-radius: 14px; background: var(--surface); padding-block: 5px 0; }
  .monitor .entry { display: grid; grid-template-columns: 42px minmax(0,1fr) minmax(135px,25%) 18px; gap: 2px 16px; align-items: center; }
  .monitor .identity { grid-row: span 2; }
  .monitor .meta { grid-column: span 2; }
  .monitor .chevron { grid-column: 4; grid-row: 1/3; }
  .monitor .event { grid-column: 2/-1; margin-top: 3px; }
  .event b { color: var(--text); margin-left: 4px; }
  .expanded { padding: 0 0 12px; }
  .trace, .evidence { padding: 10px 14px; background: var(--surface); font-size: .875em; border-radius: 9px; margin-bottom: 8px; }
  .trace { padding-block: 6px; color: var(--muted); }
  .evidence { background: color-mix(in srgb, var(--tone) 7%, var(--surface)); }
  .evidence p { margin: 4px 0 0; }
  .evidence .row { color: var(--text); }
  .branch { font-family: var(--mono); min-width: 0; }
  .link { color: var(--accent); font-weight: 620; padding-inline: 3px; }
  .actions .link { font-size: 1.08em; }
  .warning { color: var(--warn); }
  .pager { padding-block: 13px; font-size: .85em; }
  .pager button { padding: 7px; }
  button:focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; }
  @container workers (max-width: 710px) {
    .metric { gap: 0 5px; }
    .metric .token { width: 26px; height: 28px; }
    .metric .token :global(svg) { width: 17px; }
    .tools .filter span { display: none; }
    .tools h2 { width: 100%; flex: auto; }
    .search { flex: 1; }
    .headings { display: none; }
    .entry.grid { grid-template-columns: auto minmax(0,1fr) minmax(0,38%) 17px; gap: 4px 6px; }
    .grid .identity { display: contents; }
    .grid .identity strong { grid-area: 1/2; font-size: .93em; }
    .grid .num { grid-area: 1/1; align-self: start; }
    .grid .status { grid-area: 1/3; justify-self: end; }
    .grid .chevron { grid-area: 1/4; }
    .grid .meta { grid-area: 2/1/3/3; }
    .grid .extra { grid-area: 2/3/3/5; text-align: right; }
    .updated { display: none; }
  }
  @container workers (max-width: 520px) {
    .tools h2 { display: none; }
    .tools { gap: 6px; margin: 17px 0 8px; }
    .tools select, .search, .filter { padding: 0 8px; height: 43px; font-size: .81em; }
    .summary { padding: 11px 0; margin: 18px auto; }
    .metric { font-size: .74em; gap: 0 4px; padding: 2px; }
    .metric .token { grid-row: 1; background: none; width: auto; }
    .metric strong { align-self: center; font-size: 1.45em; }
    .metric span:last-child { grid-column: span 2; text-align: center; }
    .grid .extra, .grid .status, .grid .meta { font-size: .795em; }
    .monitor { padding: 0 9px; }
    .monitor.shown { padding-inline: 14px; }
    .monitor .entry { grid-template-columns: auto minmax(0,1fr) 17px; gap: 6px 9px; padding-block: 16px; }
    .monitor .identity { grid-column: 1/3; grid-row: 1; }
    .monitor .identity strong { font-size: .96em; }
    .monitor .token { display: none; }
    .monitor .chevron { grid-column: 3; grid-row: 1; }
    .monitor .extra { grid-column: 2/4; }
    .monitor .event { grid-column: 1/4; }
  }
  @container workers (max-width: 350px) {
    .metric .token { display: none; }
    .metric strong { grid-column: span 2; text-align: center; }
    .metric { font-size: .68em; }
    .tools { flex-wrap: wrap; }
    .search { min-width: 100%; }
    .grid .identity strong { grid-area: 2/1/3/5; }
    .grid .meta { grid-area: 3/1/4/3; }
    .grid .extra { grid-area: 3/3/4/5; }
    .grid .status { grid-area: 1/2/2/4; }
  }
</style>
