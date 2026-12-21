<script lang="ts">
  import { onMount } from "svelte";
  import { app } from "../lib/state.svelte";
  import { api, type DashStage, type DashTask, type OrchestrationDashboard, type Project } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import { NODE_H, NODE_W, STAGE_LABEL, STAGE_TONE, ago, layout } from "../lib/dashboardLayout";

  let { project }: { project: Project } = $props();
  let data = $state<OrchestrationDashboard | null>(null);
  let err = $state<string | null>(null);
  let now = $state(Date.now());
  let hover = $state<string | null>(null);
  let filter = $state<"active" | "all">("active");

  // Read-only polling, off Council's main thread; it pauses while the window is
  // hidden. Five seconds keeps it live without competing with busy workers.
  const POLL_MS = 5000;
  let loading = false;
  async function load() {
    if (typeof document !== "undefined" && document.hidden) return;
    // One snapshot at a time: a slow one never piles up behind the next poll.
    if (loading) return;
    loading = true;
    try {
      data = await api.orchestrationDashboard(project.id);
      err = null;
    } catch (e) {
      err = String(e);
    } finally {
      loading = false;
    }
  }
  onMount(() => {
    load();
    const poll = setInterval(load, POLL_MS);
    const tick = setInterval(() => (now = Date.now()), 1000);
    const vis = () => !document.hidden && load();
    document.addEventListener("visibilitychange", vis);
    return () => {
      clearInterval(poll);
      clearInterval(tick);
      document.removeEventListener("visibilitychange", vis);
    };
  });

  const s = $derived(data?.summary);
  const byId = $derived(new Map((data?.tasks ?? []).map((t) => [t.id, t])));
  const graph = $derived(data ? layout(data) : null);
  const related = $derived.by(() => {
    if (!hover || !data) return null;
    const set = new Set([hover]);
    for (const e of data.edges) if (e.from === hover || e.to === hover) { set.add(e.from); set.add(e.to); }
    return set;
  });
  const FINISHED: DashStage[] = ["done", "stopped"];
  const rows = $derived(
    (data?.tasks ?? []).filter((t) => filter === "all" || !FINISHED.includes(t.stage)),
  );
  const done = $derived(s?.stages.done ?? 0);
  const slotsUsed = $derived(s ? Math.min(s.local_running_all, s.max_workers) : 0);
  const open = (t: DashTask) => (app.view = { kind: "thread", id: t.id, projectId: project.id });
  const name = (id: string) => {
    const t = byId.get(id);
    return t ? `${t.number}. ${t.title}` : "removed task";
  };
  const short = (t: string, n = 24) => (t.length > n ? t.slice(0, n - 1) + "…" : t);
  const since = (t: DashTask) =>
    t.stage === "ready" ? t.ready_since : t.status === "working" || t.status === "starting" ? t.started_at : t.updated_at;
  const approvals = (v: string) => (v === "all" ? "Everything" : v === "reads" ? "Reads" : v === "none" ? "Nothing" : v);

  // The pipeline strip, in lifecycle order. Stages with no tasks are left out.
  const PIPE: DashStage[] = [
    "blocked", "ready", "running", "needs_you", "awaiting_review", "in_review", "reviewing",
    "correcting", "verified", "reviewed", "done", "failed", "limited", "stopped",
  ];
</script>

<div class="page dash">
  <div class="row head">
    <h1 class="grow">Orchestration</h1>
    {#if data}
      <span class="small muted live" title="Refreshes every {POLL_MS / 1000}s while this page is open">
        <span class="dot work"></span> Live · updated {ago(now - data.generated_at)} ago
      </span>
      <span class="pill small" title="Approval mode from Settings. Shown here, never changed here.">Approvals: {approvals(data.auto_approve)}</span>
    {/if}
  </div>
  {#if err}<p class="bad small">{err}</p>{/if}

  {#if !data && !err}
    <p class="muted small">Loading…</p>
  {:else if data && s}
    <section class="tiles" aria-label="Summary">
      <div class="tile">
        <div class="label">Local slots in use</div>
        <div class="value">{s.local_running_all}<span class="of">/ {s.max_workers}</span></div>
        <div class="meter" role="meter" aria-valuemin="0" aria-valuemax={s.max_workers} aria-valuenow={slotsUsed} aria-label="Local worker slots in use">
          {#each Array(s.max_workers) as _, i}<span class:on={i < slotsUsed}></span>{/each}
        </div>
        <div class="sub">Shared by every project · {s.running} running here</div>
      </div>
      <div class="tile" class:alert={s.idle_ready > 0}>
        <div class="label">Ready but not started</div>
        <div class="value">{s.idle_ready}</div>
        <div class="sub">{s.oldest_ready_ms != null ? `Oldest waiting ${ago(s.oldest_ready_ms)}` : "Nothing waiting for a slot"}</div>
      </div>
      <div class="tile">
        <div class="label">Waiting on dependencies</div>
        <div class="value">{s.stages.blocked ?? 0}</div>
        <div class="sub">Released when their prerequisites are done</div>
      </div>
      <div class="tile" class:alert={s.awaiting_correction > 0}>
        <div class="label">Reviews</div>
        <div class="value">{s.reviews_passed}<span class="of">passed</span> {s.reviews_failed}<span class="of">failed</span></div>
        <div class="sub">{s.awaiting_correction} correcting after review · {s.retries} {s.retries === 1 ? "retry" : "retries"}</div>
      </div>
      <div class="tile">
        <div class="label">Done</div>
        <div class="value">{done}<span class="of">/ {s.total}</span></div>
        <div class="sub">{data.seats.map((x) => `${x.kind} ${x.status}`).join(" · ") || "No coordinator yet"}</div>
      </div>
    </section>

    {#if s.total}
      <section class="pipe" aria-label="Tasks by stage">
        {#each PIPE.filter((p) => s.stages[p]) as p (p)}
          <span class="stage {STAGE_TONE[p]}"><span class="sw"></span>{STAGE_LABEL[p]} <strong>{s.stages[p]}</strong></span>
        {/each}
      </section>
    {/if}

    <h2>Dependency graph</h2>
    {#if graph && graph.nodes.length}
      <p class="small muted legend">
        <span><svg width="28" height="8"><line x1="0" y1="4" x2="28" y2="4" class="edge dep" /></svg> dependency</span>
        <span><svg width="28" height="8"><line x1="0" y1="4" x2="28" y2="4" class="edge dep waiting" /></svg> still waiting</span>
        <span><svg width="28" height="8"><line x1="0" y1="4" x2="28" y2="4" class="edge review" /></svg> review</span>
        · Hover a task to trace it, click to open it.
      </p>
      <div class="graph card">
        <svg width={graph.width} height={graph.height} role="img" aria-label="Task dependency graph">
          <defs>
            <marker id="arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
              <path d="M0,0 L8,4 L0,8 z" class="arrowhead" />
            </marker>
          </defs>
          {#each graph.edges as e (e.kind + e.from + e.to)}
            <path d={e.d} class="edge {e.kind === 'review' ? 'review' : 'dep'}" class:waiting={e.waiting}
              class:dim={related && !(related.has(e.from) && related.has(e.to))} marker-end="url(#arrow)" />
          {/each}
          {#each graph.nodes as n (n.task.id)}
            {@const t = n.task}
            <g class="node {STAGE_TONE[t.stage]}" class:dim={related && !related.has(t.id)} transform="translate({n.x},{n.y})"
              role="button" tabindex="0" aria-label="{t.number}. {t.title}: {STAGE_LABEL[t.stage]}"
              onmouseenter={() => (hover = t.id)} onmouseleave={() => (hover = null)} onfocus={() => (hover = t.id)} onblur={() => (hover = null)}
              onclick={() => open(t)} onkeydown={(e) => (e.key === "Enter" || e.key === " ") && open(t)}>
              <title>{t.number}. {t.title}
{STAGE_LABEL[t.stage]}{t.blocked_by.length ? `\nWaiting on: ${t.blocked_by.map(name).join(", ")}` : ""}{t.latest_review ? `\nLatest review: ${t.latest_review.passed ? "passed" : "failed"}${t.latest_review.summary ? ` (${t.latest_review.summary})` : ""}` : ""}{t.last_activity ? `\n${t.last_activity}` : ""}</title>
              <rect width={NODE_W} height={NODE_H} rx="7" class="box" />
              <rect width="4" height={NODE_H - 12} x="6" y="6" rx="2" class="bar" />
              <text x="16" y="19" class="t1">{t.number}. {short(t.title)}</text>
              <text x="16" y="35" class="t2">{STAGE_LABEL[t.stage]}</text>
            </g>
          {/each}
        </svg>
      </div>
    {:else}
      <p class="small muted">No tasks yet. When the coordinator splits work into threads, they appear here with their dependencies.</p>
    {/if}

    <div class="row">
      <h2 class="grow">Tasks</h2>
      <div class="seg small" role="group" aria-label="Which tasks">
        <button class="ghost" class:on={filter === "active"} onclick={() => (filter = "active")}>Active</button>
        <button class="ghost" class:on={filter === "all"} onclick={() => (filter = "all")}>All</button>
      </div>
    </div>
    {#if rows.length}
      <table class="tasks">
        <thead><tr><th class="wide">Task</th><th>Stage</th><th>For</th><th>Waiting on / reviews</th><th>Latest</th></tr></thead>
        <tbody>
          {#each rows as t (t.id)}
            <tr onclick={() => open(t)} class:hl={hover === t.id} onmouseenter={() => (hover = t.id)} onmouseleave={() => (hover = null)}>
              <td><span class="name"><BackendMark kind={t.backend} size={13} /> {t.number}. {t.title}{#if t.cloud}<span class="tag">cloud</span>{/if}{#if t.review_of}<span class="tag">review of {byId.get(t.review_of)?.number ?? "?"}</span>{/if}</span></td>
              <td><span class="stage {STAGE_TONE[t.stage]}"><span class="sw"></span>{STAGE_LABEL[t.stage]}</span></td>
              <td class="num">{ago(since(t) != null ? now - (since(t) as number) : null)}</td>
              <td class="small">
                {#if t.blocked_by.length}{t.blocked_by.map(name).join(", ")}
                {:else if t.reviews_passed || t.reviews_failed}{t.reviews_passed} passed · {t.reviews_failed} failed{/if}
                {#if t.attempts}<span class="muted"> · {t.attempts} retr{t.attempts > 1 ? "ies" : "y"}</span>{/if}
              </td>
              <td class="small muted latest">
                {#if t.error && t.stage === "failed"}{t.error}
                {:else if t.latest_review && !t.latest_review.passed && t.stage === "correcting"}Review: {t.latest_review.summary}
                {:else}{t.last_activity ?? ""}{/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="small muted">{filter === "active" ? "Nothing active. Switch to All to see finished work." : "No tasks yet."}</p>
    {/if}

    {#if data.actions.length}
      <h2>Automatic handoffs</h2>
      <ul class="feed small">
        {#each data.actions.slice(0, 15) as a (a.thread_id + a.sha + a.action)}
          <li><span class="muted when">{ago(now - a.at)} ago</span> <strong>{a.action}</strong> {name(a.thread_id)} <code>{a.sha.slice(0, 7)}</code>{#if a.detail}<span class="muted"> · {a.detail}</span>{/if}</li>
        {/each}
      </ul>
    {/if}
  {/if}
</div>

<style>
  .dash { max-width: 1200px; }
  .head { gap: 10px; align-items: center; }
  .live { display: inline-flex; align-items: center; gap: 6px; }
  .pill { border: 1px solid var(--border); border-radius: 999px; padding: 2px 10px; }
  .tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(170px, 1fr)); gap: 10px; margin: 12px 0; }
  .tile { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); padding: 10px 12px; }
  .tile.alert { border-color: var(--warn); }
  .label { font-size: 12px; color: var(--muted); }
  .value { font-size: 24px; font-weight: 600; font-variant-numeric: tabular-nums; margin: 2px 0; }
  .of { font-size: 13px; font-weight: 400; color: var(--muted); margin: 0 6px 0 4px; }
  .sub { font-size: 12px; color: var(--muted); }
  .meter { display: flex; gap: 2px; margin: 4px 0 6px; }
  .meter span { flex: 1; height: 8px; border-radius: 4px; background: var(--hover); border: 1px solid var(--border); }
  .meter span.on { background: var(--accent); border-color: var(--accent); }

  .pipe { display: flex; flex-wrap: wrap; gap: 6px 14px; margin: 4px 0 8px; font-size: 13px; }
  .stage { display: inline-flex; align-items: center; gap: 6px; white-space: nowrap; }
  .stage strong { font-variant-numeric: tabular-nums; }
  .sw { width: 10px; height: 10px; border-radius: 3px; background: var(--tone); flex: none; }
  .work { --tone: var(--accent); }
  .ok { --tone: var(--ok); }
  .warn { --tone: var(--warn); }
  .bad { --tone: var(--bad); }
  .idle { --tone: var(--border); }
  .done { --tone: var(--muted); }
  p.bad { color: var(--bad); }

  .legend { display: flex; gap: 14px; align-items: center; flex-wrap: wrap; }
  .legend span { display: inline-flex; align-items: center; gap: 6px; }
  .graph { overflow: auto; padding: 4px; max-height: 60vh; }
  .graph svg { display: block; }
  .edge { fill: none; stroke: var(--muted); stroke-width: 1.5; transition: opacity 0.15s; }
  .edge.waiting { stroke-dasharray: 2 4; }
  .edge.review { stroke: var(--accent); stroke-dasharray: 6 4; }
  .arrowhead { fill: var(--muted); }
  .node { cursor: pointer; transition: opacity 0.15s; }
  .node .box { fill: var(--surface); stroke: var(--border); stroke-width: 1; }
  .node:hover .box, .node:focus .box { stroke: var(--tone); stroke-width: 2; }
  .node:focus { outline: none; }
  .node .bar { fill: var(--tone); }
  .node.done .t1 { fill: var(--muted); }
  .node.bad .box { stroke: var(--bad); }
  .t1 { font-size: 12.5px; font-weight: 600; fill: var(--text); }
  .t2 { font-size: 11.5px; fill: var(--muted); }
  .dim { opacity: 0.25; }

  .seg { display: inline-flex; border: 1px solid var(--border); border-radius: 6px; overflow: hidden; }
  .seg button { border-radius: 0; padding: 3px 10px; }
  .seg button.on { background: var(--selected); }
  table.tasks { width: 100%; table-layout: fixed; border-collapse: collapse; font-size: 13px; }
  .tasks th { text-align: left; font-weight: 500; color: var(--muted); font-size: 12px; border-bottom: 1px solid var(--border); padding: 4px 8px; }
  .tasks td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .tasks tbody tr { cursor: pointer; }
  .tasks tbody tr:hover, .tasks tr.hl { background: var(--hover); }
  .tasks .name { display: inline-flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .tasks th.wide { width: 30%; }
  .tasks th:nth-child(2) { width: 23%; }
  .tasks th:nth-child(3) { width: 8%; }
  .tasks th:nth-child(4) { width: 17%; }
  .tasks .stage { white-space: normal; }
  .tasks .num { font-variant-numeric: tabular-nums; white-space: nowrap; }
  .tasks .latest { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tag { font-size: 11px; color: var(--muted); border: 1px solid var(--border); border-radius: 4px; padding: 0 5px; }
  .feed { list-style: none; padding: 0; margin: 0; }
  .feed li { padding: 4px 0; border-bottom: 1px solid var(--border); }
  .feed .when { display: inline-block; min-width: 72px; }
</style>
