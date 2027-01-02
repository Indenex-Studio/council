<script lang="ts">
  import { app } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import { projects, cloudListDetail, elapsed } from "./projects.svelte";
  import { webSessionOf } from "./webSession";
  import { isRunning } from "./features";
  import { byNeed, isFinished } from "./reviewers";
  import BackendMark from "./BackendMark.svelte";
  import PendingApprovals from "./PendingApprovals.svelte";
  import { api, isRemote, remoteState, type WorkerRow } from "./api.svelte";
  import { isCodexHistory } from "./codexHistory";
  import { replyTime } from "./replyTime";
  import { workItems } from "./workers/work";
  import { activeRows, observationTime } from "./workers/active.svelte";
  import WorkerIcon from "./workers/WorkerIcon.svelte";

  const devices = $derived(app.settings?.devices ?? []);
  const where = $derived(app.settings?.default_device ?? "");
  async function setWhere(d: string) {
    try {
      await api.devicesDefault(d);
      await app.load();
    } catch (e) {
      app.error = String(e);
    }
  }

  const openProject = $derived(app.view.kind === "project" ? app.view.id : app.view.kind === "thread" ? app.view.projectId : null);
  const activeThread = $derived(app.view.kind === "thread" ? app.view.id : null);
  const today = $derived(new Date(chat.now).toDateString());
  let details = $state(false);

  // Reopening the Remote connection doesn't confirm the state of a worker.
  // Wait for the project store to replace the snapshot we saw offline with one
  // it requested after the gap.
  let offlineRows = $state.raw<WorkerRow[] | null>(null);
  $effect.pre(() => {
    if (remoteState.offline) offlineRows = projects.workers;
    else if (offlineRows !== projects.workers) offlineRows = null;
  });
  const connected = $derived(!remoteState.offline && offlineRows !== projects.workers && !projects.workersStale);

  // This pane spans projects. Resolve reviewer numbers only within their own
  // project. The clock updates ages on the visible page, never the whole list.
  const rows = $derived.by(() => {
    const grouped = new Map<string, WorkerRow[]>();
    for (const row of projects.workers) {
      const id = row.thread.project_id;
      if (!grouped.has(id)) grouped.set(id, []);
      grouped.get(id)!.push(row);
    }
    const now = observationTime();
    return [...grouped].flatMap(([id, workers]) => {
      const byId = new Map(workers.map(w => [w.thread.id, w]));
      const shared = activeRows(id);
      const items = shared ? [...shared.values()].filter(item => byId.has(item.id)) : workItems(id, workers, null, now, connected);
      return items.map(item => {
        const w = byId.get(item.id)!;
        const of = item.reviewOf ? byId.get(item.reviewOf)?.thread.number : undefined;
        return { w, item, of, finished: item.archived || (isFinished(w) && item.finished) };
      });
    });
  });
  type Row = (typeof rows)[number];
  const first = (a: Row, b: Row) => +(b.w.thread.project_id === openProject) - +(a.w.thread.project_id === openProject);
  const live = $derived(rows.filter(r => !r.finished).sort((a, b) => first(a, b) || byNeed(a.w, b.w)));
  const silent = (r: Row) => webSessionOf(r.w.thread)?.state === "quiet";
  const running = $derived(live.filter(r => isRunning(r.w.thread) && !silent(r)));
  const quiet = $derived(live.filter(silent));
  // What waits, stopped or needs you is in the feature list. Here it is folded away.
  const resting = $derived(live.filter(r => !isRunning(r.w.thread)));
  const finished = $derived(rows.filter(r => r.finished).sort((a, b) =>
    first(a, b) || (b.w.thread.updated_at ?? 0) - (a.w.thread.updated_at ?? 0)));
  const selected = (r: Row) => r.item.id === activeThread && r.w.thread.project_id === openProject;
  let openResting = $state((() => { try { return localStorage.getItem("council.notRunning") === "open"; } catch { return false; } })());
  function toggleResting() {
    openResting = !openResting;
    try { localStorage.setItem("council.notRunning", openResting ? "open" : ""); } catch { /* not kept */ }
  }
  let openQuiet = $state<boolean | null>(null);
  const showQuiet = $derived(openQuiet ?? quiet.some(selected));
  let openFinished = $state<boolean | null>(null);
  const showFinished = $derived(openFinished ?? finished.some(selected));

  // Follow the selected thread by default. Manual paging survives incoming
  // worker snapshots but resets on a new selection.
  const PAGE = 12;
  const scope = $derived({ openProject, activeThread });
  type Page = { scope: typeof scope; start: number };
  let activePage = $state.raw<Page | null>(null);
  let restingPage = $state.raw<Page | null>(null);
  let quietPage = $state.raw<Page | null>(null);
  let finishedPage = $state.raw<Page | null>(null);
  function page(list: Row[], request: Page | null) {
    const start = request?.scope === scope
      ? Math.min(request.start, Math.max(0, Math.floor((list.length - 1) / PAGE) * PAGE))
      : Math.max(0, Math.floor(list.findIndex(selected) / PAGE) * PAGE);
    return { start, total: list.length, items: list.slice(start, start + PAGE) };
  }
  const active = $derived(page(running, activePage));
  const waiting = $derived(page(resting, restingPage));
  const hushed = $derived(page(quiet, quietPage));
  const past = $derived(page(finished, finishedPage));
</script>

{#if openProject && !isRemote}
  {#key openProject}<PendingApprovals projectId={openProject} />{/key}
{/if}
{#snippet card(r: Row)}
  {@const { w, item, of } = r}
  {@const t = w.thread}
  {@const event = replyTime(item.eventAt, today)}
  {@const updated = replyTime(item.updated, today)}
  {@const codexCloud = t.cloud && t.backend === "codex"}
  <!-- A local CLI message such as a busy response isn't provider activity. -->
  {@const activity = codexCloud ? event && t.cloud_monitor?.last_activity === item.eventAt && t.cloud_monitor?.activity : item.activity}
  <button class="ghost wrow" class:on={selected(r)} aria-current={selected(r) ? "true" : undefined}
    title={event ? `Last confirmed event ${event.full}` : updated ? `Updated ${updated.full}` : undefined}
    style:--tone={item.tone} onclick={() => (app.view = { kind: "thread", id: t.id, projectId: t.project_id })}>
    <span class="symbol"><WorkerIcon name={item.icon} size={15} /></span>
    <span class="row headline">
      <span class="num">T{item.number}</span>
      <strong class="name">{item.cloud ? "☁ " : ""}{item.title}</strong>
    </span>
    <span class="status">
      <strong>{item.label}</strong>{#if item.detail && item.detail !== item.label}{` · ${item.detail}`}{/if}
    </span>
    {#if item.webSession && activity}<span class="muted activity small">“{activity}”</span>{/if}
    {#if details}
      {#if !item.webSession && activity && activity !== item.detail}<span class="muted activity">{activity}</span>{/if}
      {#if event}
        <span class="muted small">Last confirmed event <time title={event.full} datetime={event.iso}>{event.short}</time></span>
      {/if}
      {#if codexCloud}<span class="muted small">{cloudListDetail(t, chat.now)}</span>{/if}
    {/if}
    {#if details || item.role === "Reviewer" || openProject !== t.project_id}
      <span class="muted small">
        {#if details || item.role === "Reviewer"}<span class="tag">{item.role}{of != null ? ` of T${of}` : ""}</span>{/if}
        {#if openProject !== t.project_id}{details || item.role === "Reviewer" ? " · " : ""}{w.project_name}{/if}
        {#if updated && details} · <time title={updated.full} datetime={updated.iso}>{updated.short}</time>{/if}
      </span>
    {/if}
    {#if details}
      <span class="row small meta">
        <BackendMark kind={t.backend} size={14} />{item.account} · {item.device}
        {#if !isCodexHistory(t) && !t.cloud_monitor?.passive && t.started_at && t.status !== "done"} · {elapsed(t.started_at, chat.now)}{/if}
      </span>
      {#if item.branch}<span class="mono muted">{item.branch}</span>{/if}
    {/if}
  </button>
{/snippet}
{#snippet feed(p: ReturnType<typeof page>, label: string, turn: (next: Page) => void)}
  {#if p.total > PAGE}
    <div class="row pager">
      <span class="small muted grow" aria-live="polite">{p.start + 1}–{p.start + p.items.length} of {p.total}</span>
      <button class="ghost" aria-label="Previous {label} page" disabled={p.start === 0} onclick={() => turn({ scope, start: p.start - PAGE })}><WorkerIcon name="left" /></button>
      <button class="ghost" aria-label="Next {label} page" disabled={p.start + PAGE >= p.total} onclick={() => turn({ scope, start: p.start + PAGE })}><WorkerIcon name="right" /></button>
    </div>
  {/if}
  <div class="rows">
    {#each p.items as r (r.w.thread.project_id + "/" + r.item.id)}{@render card(r)}{:else}<p class="muted small">Nothing is running.</p>{/each}
  </div>
{/snippet}
{#if projects.workers.length === 0}
  <p class="muted small">No workers yet. Open a project and start a thread.</p>
{:else}
  <div class="kinds">
    <h2>Running now <span class="muted">{running.length}</span></h2>
    <button class="ghost toggle" title="Show activity, account, device, branch and elapsed time" aria-label="Worker details" aria-pressed={details} onclick={() => (details = !details)}>
      <WorkerIcon name="monitor" />
    </button>
  </div>
  {@render feed(active, "active", next => activePage = next)}
  {#if quiet.length}
    <button class="ghost small fin" aria-expanded={showQuiet} onclick={() => (openQuiet = !showQuiet)} title="No check-in or push for 45 minutes or longer. They may still be working."><span aria-hidden="true">{showQuiet ? "▾" : "▸"}</span> Gone quiet <span class="muted">{quiet.length}</span></button>
    {#if showQuiet}{@render feed(hushed, "quiet", next => quietPage = next)}{/if}
  {/if}
  {#if resting.length}
    <button class="ghost small fin" aria-expanded={openResting} onclick={toggleResting}><span aria-hidden="true">{openResting ? "▾" : "▸"}</span> Not running <span class="muted">{resting.length}</span></button>
    {#if openResting}{@render feed(waiting, "waiting", next => restingPage = next)}{/if}
  {/if}
  {#if finished.length}
    <button class="ghost small fin" aria-expanded={showFinished} onclick={() => (openFinished = !showFinished)}><span aria-hidden="true">{showFinished ? "▾" : "▸"}</span> Finished <span class="muted">{finished.length}</span></button>
    {#if showFinished}{@render feed(past, "finished", next => finishedPage = next)}{/if}
  {/if}
{/if}
{#if devices.length}
  <label class="row small whereto" title="Where new local workers run (the coordinator follows this too)">
    <span class="muted grow">New work on</span>
    <WorkerIcon name="desktop" size={16} />
    <select value={where} onchange={(e) => setWhere(e.currentTarget.value)} aria-label="Where new local workers run">
      <option value="">this computer</option>
      {#each devices as d (d.name)}<option value={d.name}>{d.name}</option>{/each}
    </select>
  </label>
{/if}

<style>
  button:focus-visible, select:focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; }
  .kinds { display: flex; align-items: center; gap: 2px; margin-bottom: 4px; }
  .kinds h2 { margin: 0; font-size: 13.5px; }
  .kinds h2 span { margin-left: 4px; font-weight: 450; }
  .kinds .toggle { margin-left: auto; }
  .pager button, .toggle { display: grid; place-items: center; width: 32px; height: 32px; padding: 0; color: var(--accent); }
  .toggle[aria-pressed="true"] { background: var(--selected); }
  .wrow { position: relative; width: 100%; display: flex; flex-direction: column; gap: 2px; text-align: left; overflow-wrap: anywhere; line-height: 1.5; padding: 8px 4px 8px 34px; border: 0; }
  .wrow.on { background: var(--selected); }
  .symbol { position: absolute; top: 8px; left: 0; width: 24px; height: 24px; display: grid; place-items: center; border-radius: 50%; color: var(--tone); background: color-mix(in srgb, var(--tone) 13%, var(--bg)); }
  .headline { gap: 6px; min-height: 24px; align-items: baseline; }
  .num { flex: none; color: var(--muted); font-size: 12px; font-variant-numeric: tabular-nums; }
  .name, .activity, .status { min-width: 0; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .name { font-weight: 600; }
  .status { font-size: 13px; }
  .status strong { color: var(--tone); font-weight: 600; }
  .meta { flex-wrap: wrap; gap: 4px; }
  .fin { text-align: left; padding: 12px 2px; border: none; border-top: 1px solid var(--border); border-radius: 0; font-weight: 600; }
  .fin .muted { float: right; }
  .whereto { gap: 6px; margin-top: auto; padding-top: 14px; border-top: 1px solid var(--border); }
  .whereto select { width: auto; max-width: 55%; padding: 5px 2px; }
</style>
