<script lang="ts">
  // What all projects share: worker slots, this computer and the accounts. One project's tasks
  // are on its Orchestration page. Anything Council can't measure says why instead of "Unknown".
  import { onMount } from "svelte";
  import { app } from "../state.svelte";
  import { api, isRemote, type Overview, type OverviewAccount, type OverviewProject } from "../api.svelte";
  import { ago } from "../dashboardLayout";
  import BackendMark from "../BackendMark.svelte";
  import CodexConnection from "./CodexConnection.svelte";

  let data = $state.raw<Overview | null>(null);
  let err = $state<string | null>(null);
  let now = $state(Date.now());

  // Read-only and off Council's main thread. Paused while the window is hidden.
  const POLL_MS = 10_000;
  let loading = false;
  async function load() {
    if (isRemote || loading || document.hidden) return;
    loading = true;
    try {
      data = await api.optimizationSnapshot();
      err = null;
    } catch (e) {
      err = String(e);
    } finally {
      loading = false;
      now = Date.now();
    }
  }
  onMount(() => {
    void load();
    const poll = setInterval(load, POLL_MS);
    const tick = setInterval(() => (now = Date.now()), 1000);
    document.addEventListener("visibilitychange", load);
    return () => {
      clearInterval(poll);
      clearInterval(tick);
      document.removeEventListener("visibilitychange", load);
    };
  });

  const DAY = 86_400_000;
  // "last 24 hours", or how far back Council's records go when that is less.
  const span = $derived.by(() => {
    if (!data || data.measured_from == null) return null;
    const ms = data.generated_at - data.measured_from;
    return ms >= DAY - 60_000 ? "the last 24 hours" : `the last ${ago(ms)}`;
  });
  const c = $derived(data?.computer);
  const pct = (v: number) => `${Math.round(v)}%`;
  const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
  const gib = (bytes: number) => `${Math.round(bytes / 2 ** 30)} GB`;
  const openProject = (id: string) => (app.view = { kind: "project", id, section: "orchestration" });
  const openWorker = (projectId: string, id: string) => (app.view = { kind: "thread", id, projectId });

  function running(p: OverviewProject) {
    const parts = [];
    if (p.cloud) parts.push(`${p.cloud} in the cloud`);
    if (p.local) parts.push(`${p.local} local`);
    return parts.join(", ");
  }
  function resets(ms: number | null) {
    if (ms == null) return "";
    const at = new Date(ms);
    return ms - now < DAY
      ? at.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })
      : at.toLocaleString(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" });
  }
  const windows = (a: OverviewAccount) => [
    { name: "Short window", used: a.short_used_pct, until: a.short_resets_at },
    { name: "Week", used: a.weekly_used_pct, until: a.weekly_resets_at },
  ].flatMap((w) => (w.used == null ? [] : [{ ...w, used: w.used }]));
</script>

<div class="row head">
  <h2 class="title grow">Optimization</h2>
  {#if data}<span class="small muted" title="Refreshes every {POLL_MS / 1000}s while this page is open">Updated {ago(now - data.generated_at)} ago</span>{/if}
</div>
<p class="small muted">Everything your projects share: worker slots, this computer and your accounts. Open a project to see its tasks.</p>
{#if err}<p class="bad small" role="alert">{data ? "Couldn't refresh, so these numbers are old" : "Couldn't read this page"}: {err}</p>{/if}

{#if !data && !err}
  <p class="small muted">Reading…</p>
{:else if data && c}
  <h3>Projects</h3>
  {#if data.projects.length}
    <div class="wrap">
      <table aria-label="Projects">
        <thead>
          <tr>
            <th scope="col">Project</th><th scope="col">Running</th><th scope="col">Queued</th>
            {#if span}<th scope="col">Finished</th><th scope="col">Typical wait to start</th>{/if}
          </tr>
        </thead>
        <tbody>
          {#each data.projects as p (p.id)}
            <tr>
              <th scope="row"><button class="ghost link" onclick={() => openProject(p.id)}>{p.name}</button></th>
              <td>
                {p.local + p.cloud}
                {#if p.local + p.cloud}<div class="small muted">{running(p)}</div>{/if}
                {#if p.needs_you}<div class="small warn">{p.needs_you} {p.needs_you === 1 ? "needs" : "need"} you</div>{/if}
                {#if p.quiet}<div class="small muted" title="These cloud workers are still open, but Council has heard nothing from them for a while.">{p.quiet} gone quiet</div>{/if}
              </td>
              <td>{p.queued}</td>
              {#if span}
                <td>{p.finished}</td>
                <td>{#if p.median_wait_ms != null}{ago(p.median_wait_ms)}{:else}<span class="small muted">Nothing left the queue</span>{/if}</td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    <p class="small muted">{span ? `Finished work and waits cover ${span}.` : "Council has no record of finished work yet, so that is left out."}</p>
  {:else}
    <p class="small muted">No projects yet.</p>
  {/if}

  {#each data.projects.filter((p) => p.queued) as p (p.id)}
    <section class="card queue" aria-label="Queue of {p.name}">
      <strong>Why {p.name}'s queue is waiting</strong>
      <ul class="small">
        {#each p.waiting as w (w.reason)}
          <li>
            {w.reason}.
            <span class="muted">{#each w.workers as t, i (t.id)}{i ? ", " : ""}<button class="ghost link small" onclick={() => openWorker(p.id, t.id)}>T{t.number}</button>{/each}</span>
          </li>
        {/each}
        {#if p.unchecked}<li class="muted">{plural(p.unchecked, "more queued worker")} not checked here.</li>{/if}
      </ul>
    </section>
  {/each}

  <h3>This computer</h3>
  <div class="tiles">
    <div class="tile">
      <div class="label">Local worker slots</div>
      <div class="value">{c.slots_used}<span class="of">/ {c.slots}</span></div>
      <div class="sub">
        {#if c.slot_use != null && span}In use {pct(c.slot_use * 100)} of {span}{:else}Cloud workers don't need one{/if}
        {#if c.idle_while_ready_ms >= 60_000}<div class="warn">Free for {ago(c.idle_while_ready_ms)} while work was ready</div>{/if}
      </div>
    </div>
    <div class="tile">
      <div class="label">Processor</div>
      {#if c.cpu_used_pct != null}<div class="value">{pct(c.cpu_used_pct)}</div><div class="sub">By everything here</div>
      {:else}<div class="sub">{c.supported ? "Couldn't be read this time." : "Council can read this only on Linux."}</div>{/if}
    </div>
    <div class="tile">
      <div class="label">Memory</div>
      {#if c.memory_used_pct != null}<div class="value">{pct(c.memory_used_pct)}</div><div class="sub">{c.memory_total_bytes ? `Of ${gib(c.memory_total_bytes)}` : ""}</div>
      {:else}<div class="sub">{c.supported ? "Couldn't be read this time." : "Council can read this only on Linux."}</div>{/if}
    </div>
    <div class="tile">
      <div class="label">Builds and tests</div>
      <div class="value">{c.builds}</div>
      <div class="sub">{c.builds_waiting ? `${c.builds_waiting} waiting for a turn` : "Run here by Council's checks"}</div>
    </div>
  </div>
  {#if data.devices.length}
    <p class="small muted">Other devices: {data.devices.map((d) => `${d.name} (${plural(d.running, "worker")} running)`).join(", ")}. Council doesn't read their processor or memory.</p>
  {/if}

  <h3>Accounts</h3>
  {#if data.accounts.length}
    <div class="wrap">
      <table aria-label="Accounts">
        <thead><tr><th scope="col">Account</th><th scope="col">Workers running</th><th scope="col">Usage</th></tr></thead>
        <tbody>
          {#each data.accounts as a (a.id)}
            <tr>
              <th scope="row"><span class="account"><BackendMark kind={a.kind} size={16} /> {a.name}</span></th>
              <td>
                {a.running}
                {#each a.models as m (m.name)}
                  <div class="small muted">{m.workers > 1 ? `${m.workers} × ` : ""}{m.name}{#if !m.confirmed}{" "}<span title="Council asked for this model. The provider hasn't confirmed it, which is normal for cloud workers.">(requested)</span>{/if}</div>
                {/each}
              </td>
              <td>
                {#if a.limited}<div class="warn">At its usage limit{a.limited_until ? ` until ${resets(a.limited_until)}` : ""}</div>{/if}
                {#each windows(a) as w (w.name)}
                  <div class="usage">
                    <span>{w.name}: {pct(w.used)} used</span>
                    <span class="meter" role="meter" aria-label="{a.name}, {w.name}" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(w.used)}><span style="width:{w.used}%" class:high={w.used >= 90}></span></span>
                    {#if w.until}<span class="small muted">resets {resets(w.until)}</span>{/if}
                  </div>
                {/each}
                {#if windows(a).length}
                  {#if a.usage_read_at}<div class="small muted">Read {ago(now - a.usage_read_at)} ago</div>{/if}
                {:else if !a.limited}
                  <span class="small muted">No current reading. The account reports its usage when it works on this computer, not from the cloud.</span>
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {:else}
    <p class="small muted">No accounts yet. Add one under Accounts.</p>
  {/if}

  <CodexConnection codex={data.codex} {now} open={openWorker} />
{/if}

<style>
  .head { flex-wrap: wrap; }
  .title { margin: 0; }
  h3 { font-size: 14px; margin: 18px 0 6px; font-weight: 600; }
  p { margin: 6px 0; }
  .bad { color: var(--bad); }
  .warn { color: var(--warn); }
  .wrap { overflow: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; font-variant-numeric: tabular-nums; }
  th { text-align: left; font-weight: 500; }
  thead th { color: var(--muted); font-size: 12px; white-space: nowrap; }
  th, td { padding: 6px 8px; border-bottom: 1px solid var(--border); vertical-align: top; }
  .link { padding: 0; color: var(--accent); text-align: left; }
  .queue { margin-top: 8px; padding: 10px 12px; }
  .queue ul { margin: 4px 0 0; padding-left: 18px; }
  .tiles { display: grid; grid-template-columns: repeat(auto-fit, minmax(115px, 1fr)); gap: 10px; }
  .tile { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); padding: 10px 12px; }
  .label, .sub { font-size: 12px; color: var(--muted); }
  .value { font-size: 22px; font-weight: 600; font-variant-numeric: tabular-nums; margin: 2px 0; }
  .of { font-size: 13px; font-weight: 400; color: var(--muted); margin-left: 4px; }
  .account { display: inline-flex; align-items: center; gap: 6px; }
  .usage { display: flex; flex-wrap: wrap; align-items: center; gap: 4px 8px; }
  .meter { display: inline-block; width: 56px; height: 6px; border-radius: 3px; background: var(--hover); border: 1px solid var(--border); overflow: hidden; }
  .meter span { display: block; height: 100%; background: var(--accent); }
  .meter .high { background: var(--warn); }
</style>
