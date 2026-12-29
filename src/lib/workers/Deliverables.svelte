<script lang="ts">
  import { untrack } from "svelte";
  import { api, type Deliverable, type ProjectDelivery } from "../api.svelte";
  import { app } from "../state.svelte";
  import { ago } from "../dashboardLayout";
  import WorkerIcon from "./WorkerIcon.svelte";

  let { projectId, active }: { projectId: string; active: boolean } = $props();
  let data = $state.raw<ProjectDelivery | null>(null);
  let error = $state("");
  let expanded = $state<string | null>(null);
  let busy = $state(false);
  let asking = $state(false);
  let request = 0;

  async function load() {
    const mine = ++request;
    try {
      const next = await api.projectDelivery(projectId);
      if (mine !== request) return;
      data = next;
      error = "";
    } catch (e) {
      if (mine === request) error = String(e);
    }
  }
  $effect(() => {
    if (!active) return;
    untrack(() => void load());
    const timer = setInterval(load, 5000);
    return () => { request++; clearInterval(timer); };
  });
  async function act(what: () => Promise<unknown>) {
    busy = true;
    try {
      await what();
      await load();
    } catch (e) {
      error = String(e);
    } finally {
      busy = asking = false;
    }
  }

  const who: Record<Deliverable["next"]["who"], string> = {
    you: "You", owner: "Owner", coordinator: "Coordinator", council: "Council", reviewer: "Reviewer", nobody: "Nobody",
  };
  const execution: Record<Deliverable["execution"], string> = {
    queued: "Queued", sent: "Start sent, not confirmed", acknowledged: "Started, no work seen yet", running: "Running",
    disconnected: "Monitoring stopped. The cloud task may still be running", uncertain: "Unknown. It may still be running",
    stopped: "Stopped, confirmed", failed: "Failed", completed: "Turn finished",
  };
  /** The furthest step that is proven. A later one never stands in for an earlier one. */
  function stage(d: Deliverable) {
    if (d.assignment === "closed") return d.review === "passed" ? "Done" : "Closed";
    if (d.pr_url && d.review === "passed") return "Pull request open";
    if (d.review === "passed") return d.publication === "on hold" ? "Reviewed, on hold" : "Ready for pull request";
    if (d.review === "changes requested" || d.review === "failed") return "Changes requested";
    if (d.review === "under review" || d.review === "partly reviewed") return "Under review";
    if (d.review === "waiting for a reviewer") return "Waiting for review";
    if (d.execution === "queued") return "Queued";
    if (d.execution === "sent") return "Requested";
    if (d.evidence.some(e => e.current && e.outcome === "passed" && (e.kind === "test" || e.kind === "proof"))) return "Tested";
    return d.execution === "running" ? "Running" : execution[d.execution].split(/[.,]/)[0];
  }
  const tone = (d: Deliverable) => d.next.who === "you" || d.blockers.length ? "warn" : d.review === "passed" ? "ok" : "";
  const short = (sha: string | null) => sha?.slice(0, 8) ?? "";
  function span(ms: number | null) {
    if (ms == null) return "not reached";
    const m = Math.round(ms / 60_000);
    return m < 60 ? `${m} min` : `${Math.floor(m / 60)} h ${m % 60} min`;
  }
  const times = {
    to_first_build_ms: "To the first build or test that passed", to_ready_ms: "To the first hand-in", to_pr_ready_ms: "To ready for a pull request",
    waiting_for_slot_or_files_ms: "Waited for a slot or files", waiting_for_review_ms: "Waited for reviews",
  };
  const counts = {
    reviews: "Reviews", correction_rounds: "Correction rounds", handoffs: "Handoffs", full_proofs: "Full proofs",
    sessions_started: "Sessions started", duplicate_launches_avoided: "Duplicate starts avoided",
  };
  function open(id: string) { app.view = { kind: "thread", id, projectId }; }
</script>

{#snippet threads(list: { id: string; number: number }[])}
  {#each list as t, i (t.id)}{i ? ", " : " "}<button class="link" onclick={() => open(t.id)}>T{t.number}</button>{/each}
{/snippet}

{#if error}
  <p class="row notice" role="alert"><WorkerIcon name="warn" /><span class="grow">Deliverables: {error}</span><button onclick={load}>Retry</button></p>
{/if}
{#if data?.paused}
  {@const p = data.paused}
  <div class="notice paused" role="status">
    <div class="row">
      <strong class="grow">This project is paused{p.reason ? `: ${p.reason}` : ""}</strong>
      <button class="primary" disabled={busy || !active} onclick={() => act(() => api.projectResume(projectId))}>Resume project</button>
    </div>
    <p>Nothing new starts, and no message, review, retry or pull request goes out. Branches, files, findings and open approvals are kept.
      {#if p.reminders_cancelled}Cancelled reminders: {p.reminders_cancelled}.{/if}</p>
    {#if p.stopped.some(t => t.confirmed)}<p>Stopped, confirmed:{@render threads(p.stopped.filter(t => t.confirmed))}</p>{/if}
    {#if p.stopped.some(t => !t.confirmed)}<p>Asked to stop, not confirmed yet:{@render threads(p.stopped.filter(t => !t.confirmed))}</p>{/if}
    {#if p.remote.length}<p>May still be running in the cloud, where Council can't stop them:{@render threads(p.remote)}. What they push is kept.</p>{/if}
  </div>
{/if}
{#if data && (data.enabled || data.deliverables.length)}
  <section aria-label="Deliverables">
    <div class="row head">
      <h2 class="grow">Deliverables</h2>
      {#if !data.paused}
        {#if asking}
          <span class="small">Stop local workers and hold everything else?</span>
          <button disabled={busy} onclick={() => act(() => api.projectPause(projectId, null))}>Pause</button>
          <button class="ghost" disabled={busy} onclick={() => asking = false}>Cancel</button>
        {:else}
          <button class="ghost" disabled={busy || !active} onclick={() => asking = true}>Pause project</button>
        {/if}
      {/if}
    </div>
    {#each data.deliverables as d (d.id)}
      <article class={tone(d)}>
        <button class="row line" aria-expanded={expanded === d.id} onclick={() => expanded = expanded === d.id ? null : d.id}>
          <span class="number">T{d.number}</span>
          <span class="grow title">{d.title}</span>
          <span class="stage">{stage(d)}</span>
        </button>
        <p class="next"><strong>{who[d.next.who]}:</strong> {d.next.action}</p>
        {#each d.blockers as blocker}<p class="blocker"><WorkerIcon name="warn" size={14} /> {blocker}</p>{/each}
        {#if expanded === d.id}
          <dl>
            <dt>Owner</dt><dd><button class="link" onclick={() => open(d.id)}>T{d.number}</button> · {d.backend === "claude" ? "Claude" : "Codex"}{d.cloud ? " in the cloud" : ""}{d.account ? ` · ${d.account}` : ""}</dd>
            {#if d.part_of}<dt>Part of</dt><dd>T{d.part_of}</dd>{/if}
            {#if d.led_by}<dt>Lead</dt><dd>T{d.led_by}, on a computer</dd>{/if}
            {#if d.acceptance}<dt>Done when</dt><dd>{d.acceptance}</dd>{/if}
            <dt>Session</dt><dd>{execution[d.execution]}</dd>
            <dt>Branch</dt><dd>{d.branch ?? "none yet"}{d.head ? ` at ${short(d.head)}` : ""}</dd>
            <dt>Last verified</dt><dd>{d.milestone ? `${d.milestone.text}${d.milestone.sha ? ` at ${short(d.milestone.sha)}` : ""}, ${ago(Date.now() - d.milestone.at)} ago` : "nothing yet"}</dd>
            <dt>Review</dt><dd>{d.review}{d.ready_sha ? ` (handed in at ${short(d.ready_sha)})` : ""}</dd>
            <dt>Pull request</dt><dd>{d.publication}</dd>
            <dt>Files</dt><dd>{d.files.paths.join(", ") || "the whole project"}{d.files.held ? "" : " (free for others)"}</dd>
            {#if d.decisions.length}<dt>Your decision</dt><dd>{#each d.decisions as q (q.id)}<div>{q.question}</div>{/each}</dd>{/if}
            {#if d.findings.length}<dt>Open findings</dt><dd>{#each d.findings as f (f.id)}<div><strong>{f.id}</strong> {f.problem}</div>{/each}</dd>{/if}
            {#if d.parts.length}<dt>Parts</dt><dd>{#each d.parts as p (p.id)}<div><button class="link" onclick={() => open(p.id)}>T{p.number}</button> {p.output}: {{ working: "being made", handed: "waiting for the owner", integrated: "in the branch", dropped: "dropped" }[p.state]}</div>{/each}</dd>{/if}
            {#if d.evidence.length}<dt>Checks</dt><dd>{#each d.evidence as e}<div><code>{e.command}</code> {e.outcome} at {short(e.commit)}{e.current ? "" : " (older commit)"}{e.kind === "packaging" ? " (packaging only)" : ""}{e.skipped.length ? `, ${e.skipped.length} skipped` : ""}{e.failures.length ? `, ${e.failures.length} failed` : ""}</div>{/each}</dd>{/if}
            <dt>Measured</dt><dd class="metrics">
              {#each Object.entries(times) as [key, label]}<div>{label}: {span(d.metrics[key] ?? null)}</div>{/each}
              {#each Object.entries(counts) as [key, label]}<div>{label}: {d.metrics[key] ?? 0}</div>{/each}
            </dd>
          </dl>
        {/if}
      </article>
    {:else}
      <p class="small">No open deliverable. The coordinator starts one worker for each thing you ask for.</p>
    {/each}
  </section>
{/if}

<style>
  section { margin-top: 18px; overflow-wrap: anywhere; }
  h2 { font-size: 1.1em; margin: 0; }
  .head { flex-wrap: wrap; }
  .notice { margin-top: 18px; border: 1px solid var(--border); background: var(--surface); font-size: .9em; border-radius: 10px; padding: 12px; }
  .paused p { margin: 6px 0 0; }
  article { border: 1px solid var(--border); border-radius: 10px; margin-top: 8px; padding: 10px 12px; }
  .line { background: none; border: none; padding: 0; text-align: left; width: 100%; }
  .number, .next, .small { color: var(--muted); }
  .title { font-weight: 600; }
  .stage { border: 1px solid var(--border); border-radius: 999px; font-size: .8em; padding: 2px 9px; }
  .warn .stage { color: var(--warn); }
  .ok .stage { color: var(--ok, var(--accent)); }
  .next, .blocker { font-size: .9em; margin: 4px 0 0; }
  .blocker { color: var(--warn); }
  .link { background: none; border: none; color: var(--accent); padding: 0; }
  dl { display: grid; grid-template-columns: minmax(90px, max-content) 1fr; gap: 6px 14px; font-size: .9em; margin: 10px 0 0; }
  dt { color: var(--muted); }
  dd { margin: 0; min-width: 0; }
  .metrics { color: var(--muted); }
</style>
