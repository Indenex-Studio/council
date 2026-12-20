<script lang="ts">
  import { api, isRemote, type MigrationPreview } from "./api.svelte";
  import { app } from "./state.svelte";
  import { nativeRouting } from "./orchestration";
  import { projects } from "./projects.svelte";

  const desktop = nativeRouting && !isRemote;
  let selected = $state("");
  // A deleted project counts as a switch too.
  const projectId = $derived(projects.list.some(p => p.id === selected) ? selected : "");
  let report = $state.raw<MigrationPreview | null>(null);
  let readAt = $state(0);
  let loading = $state(false);
  let error = $state("");
  let request = 0;

  function clear() {
    request++;
    report = null;
    error = "";
    loading = false;
  }
  $effect(() => {
    void projectId;
    clear();
  });

  const account = (id: string | null) => id ? app.accounts.find(a => a.id === id)?.name ?? id : "no account";

  async function preview() {
    if (!desktop || !projectId || loading) return;
    const id = projectId;
    clear();
    const current = request;
    loading = true;
    try {
      const result = await api.orchestrationMigrationPreview(id);
      if (current !== request) return;
      if (result?.project_id !== id || !Array.isArray(result.routes) || !Array.isArray(result.overrides)) {
        throw new Error("Invalid migration preview.");
      }
      if (result.status !== "preview") throw new Error(result.reason || "Preview unavailable.");
      report = result;
      readAt = Date.now();
    } catch (e) {
      if (current === request) error = String(e);
    } finally {
      if (current === request) loading = false;
    }
  }
</script>

{#if desktop}
  <details class="card">
    <summary>Migration preview</summary>
    <p class="small">See how a project's saved accounts and models route today. This only reads Council's local data. It changes nothing and starts no model.</p>
    <div class="row">
      <label class="row">Project
        <select aria-label="Migration project" value={projectId} onchange={e => (selected = e.currentTarget.value)}>
          <option value="">Choose a project</option>
          {#each projects.list as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
        </select>
      </label>
      <button type="button" disabled={!projectId || loading} onclick={preview}>Preview migration</button>
    </div>
    {#if loading}<span class="small" role="status">Reading saved choices…</span>{/if}
    {#if error}<div class="error-box small" role="alert">{error}</div>{/if}
    {#if report}
      <section aria-label="Migration preview result">
        <div class="small muted">Read at {new Date(readAt).toLocaleTimeString()}. Preview again after changing settings.</div>
        {#if report.delegation}
          <strong class="small">A new worker would use</strong>
          {#each Object.entries(report.delegation) as [name, choice]}
            <div class="sample small">
              {name === "default" ? "No provider named" : name} · <strong>{choice.account_id ? account(choice.account_id) : choice.status}</strong>
              <div class="muted">{choice.reason}</div>
            </div>
          {/each}
        {/if}
        <strong class="small">Routes</strong>
        {#each report.routes as route}
          <div class="sample small">
            <strong>{route.role} · {account(route.account_id)}</strong> · {route.status}
            {#if route.assignment === "candidate"} · candidate{/if}
            {#if route.thread_id} · <code>{route.thread_id}</code>{/if}
            <div>Model · {route.model ?? "unknown"} &nbsp; Effort · {route.effort ?? "unknown"} &nbsp; Transport · {route.transport ?? "unknown"}</div>
            <div>Source · {route.model_source ?? "unknown"} &nbsp; Coverage · {route.coverage} &nbsp; Allowance · {route.allowance}</div>
            {#if route.thread_id && (route.stored_model || route.stored_account_id !== route.account_id)}
              <div>Saved · {account(route.stored_account_id)} · {route.stored_model ?? "no model"}</div>
            {/if}
            <div class="muted">{route.reason}</div>
          </div>
        {/each}
        <details>
          <summary class="small">Saved settings and overrides ({report.overrides.length})</summary>
          <pre class="small">{JSON.stringify({ settings: report.legacy, overrides: report.overrides }, null, 2)}</pre>
        </details>
      </section>
    {/if}
  </details>
{/if}

<style>
  .card { margin-bottom: 16px; overflow-wrap: anywhere; }
  summary { cursor: pointer; font-weight: 600; }
  .row { flex-wrap: wrap; }
  label, select { max-width: 100%; min-width: 0; }
  select { width: auto; }
  section { display: grid; gap: 8px; margin-top: 10px; }
  .sample { border-top: 1px solid var(--border); padding: 8px 0; }
  pre { white-space: pre-wrap; margin: 6px 0; }
</style>
