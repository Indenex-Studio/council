<script lang="ts">
  import type {
    Freshness, OptimizationSnapshot, ProviderUsage, SchedulingAction, SchedulingBlock,
    Throughput, VerificationAggregate, Workload,
  } from "./types";

  let { snapshot }: { snapshot: OptimizationSnapshot | null } = $props();

  const detailsId = $props.id();
  let selectedId = $state<string | null>(null);
  const project = $derived(snapshot?.projects.find(p => p.project_id === selectedId) ?? snapshot?.projects[0]);
  const showQuota = $derived(snapshot?.providers?.some(p => observedQuota(p.observed_quota)));

  const numbers = new Intl.NumberFormat(undefined, { maximumSignificantDigits: 4 });
  const dates = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
  const label = (value: string | null) => value?.trim() || "Unknown";

  function count(value: number | null) {
    return value != null && Number.isSafeInteger(value) && value >= 0 ? String(value) : "Unknown";
  }

  function measure(value: number | null | undefined, unit: string | undefined) {
    return value != null && Number.isFinite(value) && unit?.trim()
      ? `${numbers.format(value)} ${unit.trim()}` : "Unknown";
  }

  function validPct(value: number) {
    return Number.isFinite(value) && value >= 0 && value <= 100;
  }

  function percent(value: number | null) {
    return value != null && validPct(value) ? `${numbers.format(value)}%` : "Unknown";
  }

  function dateOf(ms: number | null) {
    if (ms == null || !Number.isSafeInteger(ms) || ms <= 0) return null;
    const date = new Date(ms);
    return Number.isFinite(date.getTime()) ? date : null;
  }

  function observedQuota(quota: ProviderUsage["observed_quota"]) {
    return quota && dateOf(quota.observed_at_ms) && validPct(quota.used_pct) ? quota : null;
  }

  const blocks: Record<SchedulingBlock, string> = {
    Disabled: "Scheduling disabled", Recovery: "Lease recovery", Invalid: "Invalid request",
    NotReady: "Not ready", Outstanding: "Outstanding lease", Workers: "Worker limit",
    GlobalCompile: "Shared build limit", BuildPressure: "Build pressure",
    DeviceBuildPressure: "Device build pressure", ProviderPressure: "Provider pressure",
    AgingReservation: "Reserved for older work", Device: "Device unavailable",
    UnknownProvider: "Provider capacity unknown", Provider: "Provider limit", Exclusive: "Exclusive lock",
    Cpu: "CPU", Memory: "Memory", Disk: "Disk", Io: "I/O slots", Gpu: "GPU slots",
    Network: "Network slots", Compile: "Device build limit",
  };

  function advice(action: SchedulingAction | null) {
    if (action === "Admit") return "Admit";
    if (!action || typeof action !== "object") return "Unknown";
    if ("WaitFor" in action) return `Wait for ${label(action.WaitFor)}`;
    if ("Skip" in action) return `Skip · ${label(action.Skip)}`;
    if ("Defer" in action) return `Defer · ${blocks[action.Defer] ?? "Unknown"}`;
    return "Unknown";
  }

  function placement(device: string | null | undefined) {
    return device === "" ? "Local" : label(device ?? null);
  }

  function metric(value: number | null) {
    return value != null && Number.isFinite(value) && value >= 0 ? numbers.format(value) : "Unknown";
  }

  // A lower compute figure can coexist with a safety regression. The backend's
  // target flag alone says nothing about sample strength or retiring CI checks.
  function adaptVerification(report: VerificationAggregate) {
    const { kind, matched_merges, regressions, compute_per_merge_savings_pct: change } = report;
    const source = { observed: "Observed", projected: "Projected (estimate)", simulated: "Simulated (synthetic)" }[kind];
    const notes: string[] = [];
    if (regressions.length) {
      notes.push("Safety override · " + regressions.map(reason => reason.replaceAll("_", " ")).join(", "));
    }
    if (report.insufficient_coverage || !Number.isSafeInteger(matched_merges) || matched_merges < 2 || !Number.isFinite(change)) {
      notes.push("Insufficient data");
    }
    if (report.unconfirmed_models.length) {
      notes.push(`Rows excluded for unconfirmed models · ${report.unconfirmed_models.length}`);
    }
    if (report.compare_models) notes.push("Descriptive model comparison only");
    if (matched_merges === 2) notes.push("Exploratory only");
    if ([report.baseline, report.candidate].some(side => side.expenditure_usd_micros == null)) {
      notes.push("Expenditure telemetry missing");
    }
    if (notes.length || change == null) return { source, notes, difference: null };
    const difference = change === 0 ? "No change" : `${numbers.format(Math.abs(change))}% ${change > 0 ? "lower" : "higher"}`;
    return { source, notes, difference: kind === "observed" ? difference : `${source} · ${difference}` };
  }

  function workload(value: Workload | null) {
    return value ? `${count(value.active)} / ${count(value.capacity)}` : "Unknown";
  }
</script>

{#snippet observation(ms: number | null, freshness: Freshness)}
  {@const date = dateOf(ms)}
  {@const stale = freshness === "stale" || snapshot?.freshness === "stale"}
  <span class="small muted" class:stale>
    {stale ? "Stale" : freshness === "fresh" && date ? "Fresh" : "Freshness unknown"}
    {#if date} · <time datetime={date.toISOString()}>{dates.format(date)}</time>{/if}
  </span>
{/snippet}

{#snippet throughput(sample: Throughput | null)}
  {#if sample}
    {sample.tasks_per_hour != null && sample.tasks_per_hour >= 0 ? measure(sample.tasks_per_hour, "tasks/h") : "Unknown"}
    <div class="small muted">{label(sample.label)} · Completed {count(sample.completed)}</div>
  {:else}
    Unknown
  {/if}
{/snippet}

{#snippet reasons(items: readonly string[] | null)}
  {#if items?.length}
    <ul>{#each items as item}<li>{label(item)}</li>{/each}</ul>
  {:else}
    <span class="muted">{items ? "None reported" : "Unknown"}</span>
  {/if}
{/snippet}

<section class="dashboard" aria-label="Optimization diagnostics">
  <header class="row">
    <h2>Optimization</h2>
    {#if snapshot}{@render observation(snapshot.captured_at_ms, snapshot.freshness)}{/if}
  </header>

  {#if !snapshot}
    <p class="small muted">No optimization snapshot available.</p>
  {:else}
    {#if project}
      <p class="small muted">Select a project for queue details and recommendations.</p>
      <div class="wrap">
        <table aria-label="Project summary">
          <thead>
            <tr>
              <th scope="col">Project</th><th scope="col">Running</th><th scope="col">Queued</th>
              <th scope="col">Recent throughput</th><th scope="col">Comparison cohort</th><th scope="col">Evidence health</th>
            </tr>
          </thead>
          <tbody>
            {#each snapshot.projects as row (row.project_id)}
              {@const selected = project.project_id === row.project_id}
              <tr class:selected>
                <th scope="row">
                  <button type="button" class="ghost" aria-pressed={selected} aria-controls={detailsId}
                    onclick={() => selectedId = row.project_id}>{label(row.project_name)}</button>
                </th>
                <td>{count(row.running)}</td>
                <td>{count(row.queued)}</td>
                <td>{@render throughput(row.recent)}</td>
                <td>{@render throughput(row.cohort)}</td>
                <td>
                  <span class="status" class:stale={row.evidence?.health === "stale"}>{row.evidence?.health ?? "unknown"}</span>
                  {#if row.evidence?.detail}<div class="small muted">{row.evidence.detail}</div>{/if}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>

      <section id={detailsId} class="card details">
        <h3>{label(project.project_name)}</h3>
        <div class="reasons small">
          <div><strong>Queue reasons</strong>{@render reasons(project.queue_reasons)}</div>
          <div><strong>Bottlenecks</strong>{@render reasons(project.bottlenecks)}</div>
        </div>
        {#if project.recommendations?.length}
          <div class="wrap">
            <table aria-label="Recommendations">
              <thead>
                <tr>
                  <th scope="col">Recommendation</th><th scope="col">Adoption</th>
                  <th scope="col">Observed savings</th><th scope="col">Estimated savings</th>
                </tr>
              </thead>
              <tbody>
                {#each project.recommendations as rec}
                  <tr>
                    <th scope="row">
                      {label(rec.action)}
                      {#if rec.reason}<div class="small muted">{rec.reason}</div>{/if}
                    </th>
                    <td class="status">{rec.adoption}</td>
                    <td>{measure(rec.savings?.observed, rec.savings?.unit)}</td>
                    <td>{measure(rec.savings?.estimated, rec.savings?.unit)}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {:else}
          <p class="small muted">{project.recommendations ? "No recommendations reported." : "Recommendations unavailable."}</p>
        {/if}
      </section>
    {:else}
      <p class="small muted">No project diagnostics reported.</p>
    {/if}

    {#if snapshot.scheduling !== undefined}
      {@const report = snapshot.scheduling}
      <h3>Scheduling advice</h3>
      {#if report}
        <p class="small">All projects · Ready {count(report.ready)} · Queued {count(report.queued)}</p>
        <p class="small muted">Only proposed admissions count as ready. Only deferrals count as queued. Actual status comes from separate observations.</p>
        {#if report.reconcile?.length}
          <p class="small warning">Leases pending reconciliation · {report.reconcile.length}</p>
        {/if}
        {#if report.decisions?.length}
          <div class="wrap">
            <table aria-label="Scheduling advice">
              <thead>
                <tr>
                  <th scope="col">Job</th><th scope="col">Project</th><th scope="col">Advice</th>
                  <th scope="col">Actual status</th><th scope="col">Requested device</th><th scope="col">Actual device</th>
                  <th scope="col">Requested provider</th><th scope="col">Build slots requested</th><th scope="col">Wait (ms)</th>
                </tr>
              </thead>
              <tbody>
                {#each report.decisions as job}
                  <tr>
                    <th scope="row">{label(job.id)}</th>
                    <td>{label(job.project)}</td>
                    <td>{advice(job.action)}</td>
                    <td>{label(job.actual?.status ?? null)}</td>
                    <td>{placement(job.request?.device)}</td>
                    <td>{placement(job.actual?.device)}</td>
                    <td>{job.request?.provider === null ? "None" : label(job.request?.provider ?? null)}</td>
                    <td>{count(job.request?.needs?.compile_slots ?? null)}</td>
                    <td>{count(job.wait_ms)}</td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {:else}
          <p class="small muted">{report.decisions ? "No scheduling decisions reported." : "Scheduling decisions unavailable."}</p>
        {/if}
      {:else}
        <p class="small muted">Scheduling advice unavailable.</p>
      {/if}
    {/if}

    {#if snapshot.verification?.length}
      <h3>Verification comparisons</h3>
      <p class="small muted">A batch can span projects. These comparisons cannot justify retiring CI checks.</p>
      <div class="wrap">
        <table aria-label="Verification comparisons">
          <thead>
            <tr>
              <th scope="col">Evidence</th><th scope="col">Compute change per merge</th>
              <th scope="col">Window</th><th scope="col">Accepted/h</th><th scope="col">Merges/h</th>
              <th scope="col">Compute/merge (ms)</th><th scope="col">Spend (USD)</th>
            </tr>
          </thead>
          {#each snapshot.verification as report}
            {@const view = adaptVerification(report)}
            <tbody>
              {#each [report.baseline, report.candidate] as side, i}
                <tr>
                  {#if i === 0}
                    <th scope="rowgroup" rowspan="2">
                      {view.source}
                      <div class="small muted">{count(report.matched_merges)} matched {report.matched_merges === 1 ? "merge" : "merges"}</div>
                    </th>
                    <td rowspan="2">
                      {#each view.notes as note}<div class="small warning">{note}</div>{/each}
                      {#if view.difference}{view.difference}{/if}
                    </td>
                  {/if}
                  <th scope="row">{i === 0 ? "Baseline" : "Candidate"}</th>
                  <td>{metric(side.accepted_per_hour)}</td>
                  <td>{metric(side.merges_per_hour)}</td>
                  <td>{metric(side.compute_ms_per_merge)}</td>
                  <td>{side.expenditure_usd_micros == null ? "Unknown" : metric(side.expenditure_usd_micros / 1_000_000)}</td>
                </tr>
              {/each}
              {#if report.cohorts.length}
                <tr>
                  <td colspan="7">
                    <details class="small">
                      <summary>{view.source} · Matched cohorts ({report.cohorts.length})</summary>
                      <ul>
                        {#each report.cohorts as group}
                          <li>
                            {label(group.project)} · {label(group.cohort)} · {label(group.task)} · Concurrency {count(group.concurrency)}
                            · {label(group.provider)} ({label(group.subscription)})
                            · Baseline {label(group.baseline_model)} → Candidate {label(group.candidate_model)}
                          </li>
                        {/each}
                      </ul>
                    </details>
                  </td>
                </tr>
              {/if}
            </tbody>
          {/each}
        </table>
      </div>
    {/if}

    <h3>Device resources</h3>
    {#if snapshot.devices?.length}
      <p class="small muted">Workloads show active tasks / capacity on each device.</p>
      <div class="wrap">
        <table aria-label="Device resources">
          <thead>
            <tr>
              <th scope="col">Device</th><th scope="col">CPU used</th><th scope="col">Memory used</th>
              <th scope="col">Expensive builds</th><th scope="col">Reasoning</th><th scope="col">Observation</th>
            </tr>
          </thead>
          <tbody>
            {#each snapshot.devices as device}
              <tr>
                <th scope="row">{label(device.device)}</th>
                <td>{percent(device.cpu_used_pct)}</td>
                <td>{percent(device.memory_used_pct)}</td>
                <td>{workload(device.expensive_builds)}</td>
                <td>{workload(device.reasoning)}</td>
                <td>{@render observation(device.observed_at_ms, device.freshness)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {:else}
      <p class="small muted">{snapshot.devices ? "No devices reported." : "Device resources unavailable."}</p>
    {/if}

    <h3>Providers</h3>
    {#if snapshot.providers?.length}
      <div class="wrap">
        <table aria-label="Providers">
          <thead>
            <tr>
              <th scope="col">Provider</th><th scope="col">Account</th><th scope="col">Confirmed model</th>
              {#if showQuota}<th scope="col">Observed quota used</th>{/if}
            </tr>
          </thead>
          <tbody>
            {#each snapshot.providers as provider}
              {@const quota = observedQuota(provider.observed_quota)}
              <tr>
                <th scope="row">{label(provider.provider)}</th>
                <td>{label(provider.account)}</td>
                <td>{label(provider.confirmed_model)}</td>
                {#if showQuota}
                  <td>
                    {#if quota}
                      {percent(quota.used_pct)}
                      <div>{@render observation(quota.observed_at_ms, quota.freshness)}</div>
                    {:else}
                      <span class="muted">Not observed</span>
                    {/if}
                  </td>
                {/if}
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {:else}
      <p class="small muted">{snapshot.providers ? "No providers reported." : "Provider data unavailable."}</p>
    {/if}
  {/if}
</section>

<style>
  .dashboard { min-width: 0; overflow-wrap: anywhere; }
  header { flex-wrap: wrap; }
  h2, .details h3 { margin: 0; }
  h3 { font-size: 14px; margin: 18px 0 6px; font-weight: 600; }
  p { margin: 4px 0 8px; }
  .wrap { overflow: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; font-variant-numeric: tabular-nums; }
  th, td { border: 1px solid var(--border); padding: 5px 8px; text-align: left; vertical-align: top; min-width: 6rem; }
  thead th { background: var(--code-bg); white-space: nowrap; }
  tbody th { font-weight: 500; }
  tbody th div { font-weight: 400; }
  button { padding: 1px 4px; color: var(--accent); text-align: left; }
  .selected { background: var(--selected); }
  .selected button { font-weight: 600; }
  .details { margin-top: 8px; padding: 10px 12px; }
  .reasons { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(14rem, 100%), 1fr)); gap: 8px; margin: 6px 0 10px; }
  strong { display: block; }
  summary { cursor: pointer; }
  ul { padding-left: 18px; margin: 0; }
  .status { text-transform: capitalize; }
  .stale, .warning { color: var(--warn); font-weight: 600; }
</style>
