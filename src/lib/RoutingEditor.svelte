<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { app } from "./state.svelte";
  import ModelPolicy from "./ModelPolicy.svelte";
  import RoutingDecision from "./RoutingDecision.svelte";
  import RoutingEvidence from "./RoutingEvidence.svelte";
  import RoutingDefaults from "./RoutingDefaults.svelte";
  import {
    decisionProblem, getRouting, onCoverageExpiry, policyProblem, previewRouting, setRouting,
    type Decision, type Policy, type Provider, type RoutingTarget, type Scope, type Snapshot,
  } from "./orchestration";

  // RoutingPanel keys this component by the full scope and account identity.
  // An outstanding read, preview or save can only update its own instance.
  let { scope, target, revision = 0 }: { revision?: number; scope: Scope; target?: RoutingTarget } = $props();
  let data = $state.raw<Snapshot>();
  let policy = $state.raw<Policy>({});
  let busy = $state("");
  let error = $state("");
  let saved = $state(false);
  let decision = $state.raw<Decision>();
  let previewProvider = $state<Provider>("claude");
  let previewAccount = $state("");
  let transport = $state<boolean>();
  let request = 0;
  const provider = $derived(scope.scope !== "global" ? scope.provider : undefined);
  const backend = $derived(provider ?? policy.provider ?? previewProvider);
  const cloud = $derived(backend === "codex" && (transport ?? data?.cloud ?? false));
  const accounts = $derived(app.accounts.filter(a => a.kind === backend && app.accountHealth(a.id) !== "signed_out"));
  const accountId = $derived(target?.account_id ?? accounts.find(a => a.id === previewAccount)?.id);
  const models = $derived((data?.models ?? []).filter(m =>
    (!provider || m.provider === provider) && (!policy.provider || m.provider === policy.provider) &&
    (!target || m.account_id === target.account_id) && app.accounts.some(a => a.id === m.account_id &&
      a.kind === m.provider && app.accountHealth(a.id) !== "signed_out")));
  // Rust may serialize object keys in a different order. Preserve list order.
  function serialize(value: Policy) {
    return JSON.stringify(value, (_, v) => v && typeof v === "object" && !Array.isArray(v)
      ? Object.fromEntries(Object.keys(v).sort().map(k => [k, v[k]])) : v);
  }
  const dirty = $derived(data && serialize(policy) !== serialize(data.policy));
  // Preview's provider also qualifies the project key in T191. Submitting
  // an unqualified draft there would simulate a different override.
  const sharedProjectDraft = $derived(scope.scope === "project" && !provider && dirty);
  const problem = $derived.by(() => {
    if (provider && policy.provider && provider !== policy.provider) return "The restricted provider conflicts with this scope.";
    if (!provider && !policy.provider && policy.model && new Set(models.map(m => m.provider)).size > 1) {
      return "Restrict this model to its provider or choose a provider-specific scope.";
    }
    return policyProblem(policy, models, provider);
  });
  const mismatch = $derived(decision && decisionProblem(decision, policy, models.filter(m => !accountId || m.account_id === accountId), false));
  const agent = $derived(target && data?.agents.find(a => a.thread_id === target.id && a.provider === target.backend &&
    a.account_id === target.account_id && (target.generation == null || target.generation === a.generation)));

  function edit(value: Policy) {
    policy = value;
    decision = undefined;
    saved = false;
    error = "";
  }
  async function refresh(save = false, evidenceOnly = false) {
    if ((busy && !evidenceOnly) || (save && (!dirty || problem || mismatch))) return;
    const token = ++request;
    decision = undefined;
    busy = save ? "Saving…" : "Loading…";
    error = "";
    saved = false;
    try {
      const result = save ? await setRouting(scope, policy, transport) : await getRouting(scope, undefined, transport);
      if (token !== request) return;
      if (save && serialize(policy) !== serialize(result.policy)) {
        throw new Error("The returned policy differs from your changes. Refresh to check the stored values.");
      }
      if (!evidenceOnly || !dirty) edit(result.policy);
      data = result;
      saved = save;
    } catch (e) {
      if (token === request) {
        error = String(e);
        if (evidenceOnly && data) data = { ...data, models: [] };
      }
    } finally {
      if (token === request) busy = "";
    }
  }
  async function preview() {
    if (busy || problem) return;
    edit(policy);
    const token = ++request;
    busy = "Previewing…";
    try {
      const destination = accountId;
      const context = {
        ...((scope.scope === "agent" || scope.scope === "project") && { preview_kind: "policy" as const }),
        ...(backend === "codex" && !target && (transport !== undefined || data?.cloud) && { cloud }),
      };
      const result = await previewRouting(scope, backend, dirty ? policy : undefined, destination, context);
      if (token === request && destination === accountId) decision = result;
    } catch (e) {
      if (token === request) error = String(e);
    } finally {
      if (token === request) busy = "";
    }
  }
  $effect(() => {
    // A sign-out invalidates that account's preview, never the scope draft.
    if (previewAccount && !accountId) {
      previewAccount = "";
      decision = undefined;
    }
  });
  // A coverage change invalidates evidence and in-flight previews, while
  // the user's draft belongs to the same policy scope.
  $effect(() => onCoverageExpiry(models, () => {
    if (busy !== "Saving…") void refresh(false, true);
  }));
  let lastRevision = 0;
  $effect(() => {
    if (revision !== lastRevision && busy !== "Saving…") {
      lastRevision = revision;
      untrack(() => void refresh(false, true));
    }
  });
  onMount(() => { lastRevision = revision; void refresh(); });
</script>

<div class="editor">
  {#if data}
    {#if target}
      <div class="card small">
        <strong>Current run</strong>
        <div>Requested · {agent?.requested_model ?? "unknown"} &nbsp; Confirmed · {agent?.confirmed_model ?? "unknown"}</div>
        <div>Requested effort · {agent?.effort ?? "unknown"} &nbsp; Confirmed effort · {agent?.confirmed_effort ?? "unknown"}</div>
        <div>Requested speed · {agent?.speed ?? "unknown"}</div>
        <div class="muted">{agent?.reason || "No routing decision reported."}</div>
        {#if target.model}<div>Explicit thread model {target.model} takes precedence over this policy.</div>{/if}
      </div>
    {/if}
    <div class="small muted">
      Changes apply to future launches. An explicit thread model takes priority, followed by agent, project, provider, global and existing defaults.
    </div>
    <fieldset disabled={!!busy}>
      <ModelPolicy {policy} {models} {provider} change={edit} />
      {#if !target}
        <RoutingDefaults {policy} {models} fields={data.supported_policy_fields ?? []} change={edit} />
      {/if}
      {#if policy.profile || policy.preferred?.length || policy.fallbacks?.length}
        <div class="small muted">Profiles and routing order need automatic routing support. Preview the route to check availability. Saving preferences alone does not enable the router.</div>
      {/if}
      {#if problem}<div class="error-box small" role="alert">{problem}</div>{/if}
      <div class="row">
        {#if !provider && !policy.provider}
          <select aria-label="Preview provider" bind:value={previewProvider} onchange={() => edit(policy)}>
            <option value="claude">Claude</option>
            <option value="codex">Codex</option>
          </select>
        {/if}
        {#if !target && accounts.length}
          <select aria-label="Preview account" value={accountId ?? ""} onchange={e => { previewAccount = e.currentTarget.value; edit(policy); }}>
            <option value="">Provider only</option>
            {#each accounts as a (a.id)}<option value={a.id}>{a.name}</option>{/each}
          </select>
        {/if}
        {#if !target && backend === "codex"}
          <select aria-label="Preview transport" value={cloud ? "cloud" : "local"}
            onchange={e => { transport = e.currentTarget.value === "cloud"; void refresh(false, true); }}>
            <option value="local">Local</option>
            <option value="cloud">Codex cloud</option>
          </select>
        {/if}
        <button onclick={preview} disabled={!!problem || sharedProjectDraft}>Preview route</button>
        <span class="small muted">{sharedProjectDraft ? "Preview a provider-specific draft or the saved project policy." : "No launch or save"}</span>
      </div>
      {#if decision}
        <RoutingDecision {decision} problem={mismatch ?? ""} />
      {/if}
      <div class="row actions">
        <button class="primary" onclick={() => refresh(true)} disabled={!dirty || !!problem || !!mismatch}>Save routing</button>
        {#if dirty}<button onclick={() => edit(data!.policy)}>Discard</button>{/if}
        <button class="ghost" onclick={() => edit({})} disabled={!Object.keys(policy).length}>Clear override</button>
        <span class="grow"></span>
        <button class="ghost" onclick={() => refresh()} disabled={dirty && !error}>Refresh</button>
      </div>
    </fieldset>
  {:else if !busy}
    <button onclick={() => refresh()}>Retry loading routing</button>
  {/if}
  {#if error}<div class="error-box small" role="alert">{error}</div>{/if}
  <div class="small muted" role="status">{busy || (saved ? "Routing saved." : dirty ? "Unsaved routing changes" : "")}</div>
  {#if data}<RoutingEvidence {data} {provider} accountId={target?.account_id} />{/if}
</div>

<style>
  .editor, fieldset { display: flex; flex-direction: column; gap: 12px; overflow-wrap: anywhere; }
  fieldset { border: 0; margin: 0; padding: 0; min-width: 0; }
  .row { flex-wrap: wrap; }
  .actions { border-top: 1px solid var(--border); padding-top: 12px; }
  select { width: auto; max-width: 100%; }
</style>
