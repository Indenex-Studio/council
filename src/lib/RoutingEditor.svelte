<script lang="ts">
  import { onMount } from "svelte";
  import { app } from "./state.svelte";
  import ModelPolicy from "./ModelPolicy.svelte";
  import RoutingDecision from "./RoutingDecision.svelte";
  import RoutingEvidence from "./RoutingEvidence.svelte";
  import RoutingDefaults from "./RoutingDefaults.svelte";
  import {
    decisionProblem, getRouting, policyProblem, previewRouting, setRouting,
    type Decision, type Policy, type Provider, type RoutingTarget, type Scope, type Snapshot,
  } from "./orchestration";

  // RoutingPanel keys this component by the full scope and account identity.
  // An outstanding read, preview or save can only update its own instance.
  let { scope, target }: { scope: Scope; target?: RoutingTarget } = $props();
  let data = $state.raw<Snapshot>();
  let policy = $state.raw<Policy>({});
  let busy = $state("");
  let error = $state("");
  let saved = $state(false);
  let decision = $state.raw<Decision>();
  let previewProvider = $state<Provider>("claude");
  const provider = $derived(scope.scope !== "global" ? scope.provider : undefined);
  const backend = $derived(provider ?? policy.provider ?? previewProvider);
  const models = $derived((data?.models ?? []).filter(m =>
    (!provider || m.provider === provider) && (!policy.provider || m.provider === policy.provider) &&
    (!target || m.account_id === target.account_id) && app.accountHealth(m.account_id) !== "signed_out"));
  const dirty = $derived(data && JSON.stringify(policy) !== JSON.stringify(data.policy));
  // Preview's provider also qualifies the project key in T191. Submitting
  // an unqualified draft there would simulate a different override.
  const sharedProjectDraft = $derived(scope.scope === "project" && !provider && dirty);
  const problem = $derived(provider && policy.provider && provider !== policy.provider ?
    "The restricted provider conflicts with this scope." : policyProblem(policy, models));
  const mismatch = $derived(decision && decisionProblem(decision, policy, models));
  const agent = $derived(target && data?.agents.find(a => a.thread_id === target.id && a.provider === target.backend &&
    a.account_id === target.account_id && (target.generation == null || target.generation === a.generation)));

  function edit(value: Policy) {
    policy = value;
    decision = undefined;
    saved = false;
    error = "";
  }
  async function refresh(save = false) {
    if (busy || (save && (!dirty || problem || mismatch))) return;
    busy = save ? "Saving…" : "Loading…";
    error = "";
    saved = false;
    try {
      const result = save ? await setRouting(scope, policy) : await getRouting(scope);
      if (save && Object.keys({ ...policy, ...result.policy }).some(k => {
        const key = k as keyof Policy;
        return JSON.stringify(policy[key]) !== JSON.stringify(result.policy[key]);
      })) {
        throw new Error("The returned policy differs from your changes. Refresh to check the stored values.");
      }
      data = result;
      edit(result.policy);
      saved = save;
    } catch (e) {
      error = String(e);
    } finally {
      busy = "";
    }
  }
  async function preview() {
    if (busy || problem) return;
    edit(policy);
    busy = "Previewing…";
    try {
      decision = await previewRouting(scope, backend, dirty ? policy : undefined, target?.account_id ?? undefined);
    } catch (e) {
      error = String(e);
    } finally {
      busy = "";
    }
  }
  onMount(() => { void refresh(); });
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
  select { width: auto; }
</style>
