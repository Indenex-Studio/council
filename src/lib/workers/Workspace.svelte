<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { api, inTauri, isRemote, remoteState, streamLost, type OrchestrationDashboard } from "../api.svelte";
  import { projects } from "../projects.svelte";
  import { app } from "../state.svelte";
  import { chat } from "../chat.svelte";
  import { replyTime } from "../replyTime";
  import { workItems, fresh, type Holds } from "./work";
  import WorkerIcon from "./WorkerIcon.svelte";
  import { observationTime, shareWorkspace } from "./active.svelte";
  import WorkerMap from "./WorkerMap.svelte";
  import WorkerQueue from "./WorkerQueue.svelte";
  import Deliverables from "./Deliverables.svelte";

  let { projectId, initial }: { projectId: string; initial?: "Operations" | "Monitor" | "Map" } = $props();
  const tabs = [["Operations", "ops"], ["Monitor", "monitor"], ["Map", "map"]] as const;
  let tab = $state(untrack(() => initial) ?? (isRemote ? "Monitor" : "Operations"));
  let data = $state.raw<OrchestrationDashboard | null>(null);
  let holds = $state.raw<Holds>();
  let error = $state("");
  let loading = $state(false);
  let visible = $state(false);
  // On Remote the store may already have a current list to show.
  let awaiting = $state(isRemote && !projects.workersCurrent);
  let generation = 0;

  async function load() {
    if (!visible || document.hidden || loading) return;
    // The project store asks for the workers when a lost stream reopens. While
    // it stays open, nothing else reports a restored connection: allow Retry.
    if (isRemote && streamLost()) return;
    const visit = generation;
    loading = true;
    try {
      if (isRemote) {
        await projects.confirmWorkers();
      } else {
        const next = await api.orchestrationDashboard(projectId);
        if (visit !== generation) return;
        if (next.project_id !== projectId) throw Error("The dashboard belongs to a different project.");
        // Every launch passes through uncertain. Only a matching reservation
        // confirms a hold. No page, not even a complete one, clears a task's own.
        let reservations: Holds | undefined;
        if (inTauri && next.tasks.some(t => t.queue_phase === "uncertain")) {
          try {
            const page = await api.orchestrationHolds(null);
            reservations = { rows: page.holds.filter(r => r.hold.project === projectId), complete: page.next === null };
          } catch { /* Delivery remains unconfirmed. */ }
        }
        if (visit !== generation) return;
        data = next;
        holds = reservations;
      }
      if (visit === generation) error = "";
    } catch (e) {
      if (visit === generation) error = String(e);
    } finally {
      if (visit === generation) loading = awaiting = false;
    }
  }
  onMount(() => {
    const visibility = () => { visible = !document.hidden; };
    document.addEventListener("visibilitychange", visibility);
    visibility();
    const release = shareWorkspace({ projectId, get byId() { return byId; } });
    return () => {
      release();
      document.removeEventListener("visibilitychange", visibility);
    };
  });
  // App mounts the workspace only on the orchestration route. No background
  // reads on another route, while hidden, or while Remote is disconnected.
  $effect(() => {
    if (!visible || remoteState.offline) return;
    untrack(() => void load());
    const timer = isRemote ? undefined : setInterval(load, 5000);
    return () => {
      generation++;
      loading = false;
      awaiting = isRemote;
      clearInterval(timer);
    };
  });
  // On Remote any newer worker list will do, whoever asked for it. It also
  // answers for a request from here that failed or is still waiting.
  let shown = projects.workersRead;
  $effect(() => {
    if (!isRemote || projects.workersStale || projects.workersRead === shown) return;
    shown = projects.workersRead;
    awaiting = false;
    error = "";
  });

  const stale = $derived(!!data && !fresh(data, Math.max(chat.now, Date.now())));
  const connected = $derived(visible && !remoteState.offline && !error && !stale && !awaiting && !projects.workersStale);
  const rows = $derived(workItems(projectId, projects.workers, data, observationTime(), connected, holds));
  const byId = $derived(new Map(rows.map(w => [w.id, w])));
  const summary = $derived(connected ? data?.summary : null);
  const time = $derived(replyTime(data?.generated_at, new Date().toDateString()));
  function open(id: string) {
    if (byId.has(id)) app.view = { kind: "thread", id, projectId };
  }
</script>

<div class="workspace">
  <section aria-label="Workers">
    <div class="row heading">
      <h1 class="grow">Workers</h1>
      {#if summary}
        <div class="row slots" title="Local worker slots shared by all projects">
          Local slots <strong>{summary.local_running_all} / {summary.max_workers}</strong>
          {#if summary.max_workers <= 8}
            <div class="gauge" aria-hidden="true">
              {#each Array.from({ length: summary.max_workers }) as _, index}
                <span class:used={index < summary.local_running_all}></span>
              {/each}
            </div>
          {/if}
        </div>
      {:else if isRemote}
        <span class="row muted"><WorkerIcon name={tab === "Map" ? "map" : "monitor"} /> {tab}</span>
      {/if}
    </div>
    {#if !isRemote}
      <div class="row tabs" role="group" aria-label="Worker views">
        {#each tabs as [name, icon]}
          <button class="ghost" aria-pressed={name === tab} onclick={() => tab = name}>
            <WorkerIcon name={icon} />{name}
          </button>
        {/each}
        {#if time}<span class="row clock" title={time.full}><WorkerIcon name="time" size={15} />Updated {time.short}</span>{/if}
      </div>
    {/if}
    {#if remoteState.offline || stale || error}
      <div class="row notice" role="status">
        <WorkerIcon name="warn" />
        <span class="grow">{remoteState.offline ? "Disconnected." : stale ? "Stale dashboard." : "Refresh failed."}
          Current activity is unknown. {error}</span>
        {#if !streamLost()}<button disabled={loading} onclick={load}>Retry</button>{/if}
      </div>
    {:else if !data && (!isRemote || awaiting)}
      <p class="muted" role="status">Loading worker records…</p>
    {/if}
    {#if tab !== "Map" && !isRemote}<Deliverables {projectId} active={visible} />{/if}
    {#if tab === "Map"}
      <!-- Dependencies come with the desktop's dashboard. Remote has the review links of its worker list. -->
      {#if isRemote}<p class="muted">Dependencies are unknown on Council Remote. Only review links are shown.</p>{/if}
      <WorkerMap {rows} stale={!connected || !isRemote && !data} {open} />
    {:else if isRemote || data || error}
      <WorkerQueue {rows} {byId} monitor={tab === "Monitor"} {open}
        dashboard={data} stale={!connected} reload={load} />
    {/if}
  </section>
</div>

<style>
  .workspace { height: 100%; overflow: auto; color: var(--text); background: var(--bg); }
  section { container: workers / inline-size; margin: 0 auto; max-width: 912px; padding: 24px clamp(16px, 3.2vw, 46px) 32px; overflow-wrap: anywhere; }
  h1 { font-size: 2.125em; letter-spacing: -.03em; font-weight: 675; margin: 0; line-height: 1.4; }
  .heading, .tabs { flex-wrap: wrap; }
  .slots, .clock { color: var(--muted); font-size: .825em; }
  .slots strong { color: var(--text); }
  .gauge { display: flex; gap: 4px; }
  .gauge span { width: 11px; height: 16px; background: var(--border); border-radius: 3px; }
  .gauge .used { background: var(--accent); }
  .tabs { border-bottom: 1px solid var(--border); gap: 0 32px; margin-top: 8px; }
  .tabs button { display: flex; align-items: center; gap: 9px; color: var(--muted); height: 60px; padding: 0; font-size: .95em; border: none; border-radius: 0; }
  .tabs button[aria-pressed="true"] { font-weight: 650; color: var(--accent); box-shadow: 0 3px var(--accent); }
  .clock { margin-left: auto; }
  .notice { margin-top: 18px; border: 1px solid var(--border); background: var(--surface); color: var(--warn); font-size: .9em; border-radius: 10px; padding: 12px; }
  @container workers (max-width: 640px) {
    .tabs { gap: 0 8px; justify-content: space-between; }
    .tabs button { font-size: .875em; gap: 6px; height: 52px; }
    .clock { display: none; }
    .gauge span { width: 8px; height: 12px; }
    h1 { font-size: 1.75em; }
  }
  @container workers (max-width: 340px) {
    .gauge, .tabs :global(svg) { display: none; }
  }
</style>
