<script lang="ts">
  import { onMount } from "svelte";
  import { app } from "../lib/state.svelte";
  import { api, type DashStage, type DashTask, type OrchestrationDashboard, type Project, type StaleTask } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import { NODE_H, NODE_W, STAGE_LABEL, STAGE_TONE, ago, layout } from "../lib/dashboardLayout";

  let { project }: { project: Project } = $props();
  let data = $state<OrchestrationDashboard | null>(null);
  let err = $state<string | null>(null);
  let now = $state(Date.now());
  let hover = $state<string | null>(null);
  let filter = $state<"active" | "all" | "archived">("active");
  // The "Clear stale tasks" review: suggestions from Council, the user picks.
  let stale = $state<StaleTask[] | null>(null);
  let picked = $state<Set<string>>(new Set());
  let busy = $state(false);
  let note = $state<string | null>(null);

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
  // Archived tasks leave the graph and the counts; they stay reachable under Archived.
  const shown = $derived((data?.tasks ?? []).filter((t) => !t.archived));
  const graph = $derived(data ? layout({ tasks: shown, edges: data.edges }) : null);
  const related = $derived.by(() => {
    if (!hover || !data) return null;
    const set = new Set([hover]);
    for (const e of data.edges) if (e.from === hover || e.to === hover) { set.add(e.from); set.add(e.to); }
    return set;
  });
  const FINISHED: DashStage[] = ["done", "stopped", "finished"];
  const rows = $derived(
    filter === "archived"
      ? (data?.tasks ?? []).filter((t) => t.archived)
      : shown.filter((t) => filter === "all" || !FINISHED.includes(t.stage)),
  );

  async function reviewStale() {
    note = null;
    busy = true;
    try {
      stale = await api.orchestrationStale(project.id);
      // Pre-pick only work nothing will pick up again; tracked reviews stay the user's call.
      picked = new Set(stale.filter((c) => c.stage !== "awaiting_review" && c.stage !== "correcting").map((c) => c.id));
      if (!stale.length) note = "Nothing looks stale right now.";
    } catch (e) {
      note = String(e);
    } finally {
      busy = false;
    }
  }
  function pick(id: string, on: boolean) {
    const next = new Set(picked);
    if (on) next.add(id); else next.delete(id);
    picked = next;
  }
  async function archivePicked() {
    busy = true;
    try {
      const out = await api.orchestrationArchive(project.id, [...picked]);
      note = `Archived ${out.archived.length} task${out.archived.length === 1 ? "" : "s"}.` +
        (out.skipped.length ? ` ${out.skipped.length} left as they were (${[...new Set(out.skipped.map(([, why]) => why))].join(", ")}).` : "") +
        " Nothing was deleted; restore them under Archived.";
      stale = null;
      await load();
    } catch (e) {
      note = String(e);
    } finally {
      busy = false;
    }
  }
  async function restore(ids: string[]) {
    busy = true;
    try {
      const n = await api.orchestrationRestore(project.id, ids);
      note = `Restored ${n} task${n === 1 ? "" : "s"}.`;
      await load();
    } catch (e) {
      note = String(e);
    } finally {
      busy = false;
    }
  }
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
    "correcting", "review_failed", "verified", "reviewed", "unreviewed", "done", "finished", "failed", "limited", "stopped",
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
        <div class="sub">This computer’s, shared by every project · {s.running} running in this one</div>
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

    {#if s.total || s.archived}
      <section class="pipe" aria-label="Tasks by stage">
        {#each PIPE.filter((p) => s.stages[p]) as p (p)}
          <span class="stage {STAGE_TONE[p]}"><span class="sw"></span>{STAGE_LABEL[p]} <strong>{s.stages[p]}</strong></span>
        {/each}
        <span class="grow"></span>
        <button class="small" onclick={reviewStale} disabled={busy} title="Suggest finished, failed and abandoned tasks to archive. Nothing is deleted.">Clear stale tasks…</button>
      </section>
    {/if}
    {#if note}<p class="small muted">{note}</p>{/if}

    {#if stale && stale.length}
      <section class="card stale" aria-label="Stale tasks">
        <div class="row">
          <strong class="grow">{stale.length} task{stale.length === 1 ? "" : "s"} look stale</strong>
          <button class="ghost small" onclick={() => (picked = picked.size === stale!.length ? new Set() : new Set(stale!.map((c) => c.id)))}>
            {picked.size === stale.length ? "Select none" : "Select all"}
          </button>
        </div>
        <p class="small muted">Archiving hides a task from this page and the thread list. Its history, branch and pull request stay as they are, Council stops handling it, and you can restore it under Archived. Running and queued tasks are never suggested.</p>
        <ul class="picks">
          {#each stale as c (c.id)}
            <li>
              <label>
                <input type="checkbox" checked={picked.has(c.id)} onchange={(e) => pick(c.id, e.currentTarget.checked)} />
                <span class="pick-title">{c.number}. {c.title}</span>
                <span class="small muted">{c.reason}{#if c.pr_url} · has a pull request{/if}{#if c.dependents.length} · tasks {c.dependents.join(", ")} wait on it and stay blocked{/if}</span>
              </label>
            </li>
          {/each}
        </ul>
        <div class="row actions">
          <button class="primary" onclick={archivePicked} disabled={busy || !picked.size}>Archive {picked.size}</button>
          <button class="ghost" onclick={() => (stale = null)} disabled={busy}>Cancel</button>
        </div>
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
        <button class="ghost" class:on={filter === "archived"} onclick={() => (filter = "archived")}>Archived{s.archived ? ` (${s.archived})` : ""}</button>
      </div>
      {#if filter === "archived" && rows.length}
        <button class="ghost small" onclick={() => restore(rows.map((t) => t.id))} disabled={busy}>Restore all</button>
      {/if}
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
                {#if filter === "archived"}<button class="ghost small" onclick={(e) => { e.stopPropagation(); void restore([t.id]); }} disabled={busy}>Restore</button>
                {:else if t.error && t.stage === "failed"}{t.error}
                {:else if t.untracked && (t.stage === "unreviewed" || t.stage === "review_failed")}Not reviewed: {t.untracked}
                {:else if t.latest_review && !t.latest_review.passed && t.stage === "correcting"}Review: {t.latest_review.summary}
                {:else}{t.last_activity ?? ""}{/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="small muted">{filter === "active" ? "Nothing active. Switch to All to see finished work." : filter === "archived" ? "Nothing archived." : "No tasks yet."}</p>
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
  .pipe .grow { flex: 1; }
  .stale { margin: 8px 0 12px; padding: 10px 12px; }
  .picks { list-style: none; padding: 0; margin: 6px 0; max-height: 40vh; overflow: auto; }
  .picks li { padding: 4px 0; border-bottom: 1px solid var(--border); }
  .picks label { display: grid; grid-template-columns: auto 1fr; column-gap: 8px; align-items: baseline; cursor: pointer; }
  .picks label .small { grid-column: 2; }
  .pick-title { font-size: 13px; }
  .stale .actions { gap: 8px; margin-top: 6px; }
  .feed { list-style: none; padding: 0; margin: 0; }
  .feed li { padding: 4px 0; border-bottom: 1px solid var(--border); }
  .feed .when { display: inline-block; min-width: 72px; }
</style>
