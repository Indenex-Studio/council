<script lang="ts">
  import { untrack } from "svelte";
  import { app } from "./state.svelte";
  import RoutingDecision from "./RoutingDecision.svelte";
  import {
    decisionProblem, deniedBy, getRouting, nativeRouting, onCoverageExpiry, previewRouting, usable as selectable,
    type Decision, type Model, type Policy, type Scope, type Snapshot,
  } from "./orchestration";

  let { accountId, projectId, threadId, cloud = false, visual = false, model = $bindable(""), effort = $bindable(""),
    blocked = $bindable(false) }: {
    accountId: string;
    projectId: string;
    threadId?: string;
    cloud?: boolean;
    visual?: boolean;
    model: string;
    effort?: string;
    blocked?: boolean;
  } = $props();

  let data = $state.raw<Snapshot>();
  let error = $state("");
  const legacy = $derived(!nativeRouting || (!data && /command.*orchestration_get.*not found/i.test(error)));
  let decision = $state.raw<Decision>();
  let previewing = $state(false);
  let reload = $state(0);
  let request = 0;
  const account = $derived(app.accounts.find(a => a.id === accountId));
  const provider = $derived(account?.kind);
  const usable = $derived(!!account && app.accountHealth(account.id) !== "signed_out");
  const scope = $derived<Scope>(threadId
    ? { scope: "agent", thread_id: threadId, project_id: projectId, provider }
    : { scope: "project", project_id: projectId, provider });
  const models = $derived(data?.models.filter(m => m.account_id === accountId && m.provider === provider) ?? []);
  const rules = $derived(data?.constraints ?? data?.policy);
  const fixedModel = $derived(rules?.pinned ? rules.model : undefined);
  const fixedEffort = $derived(rules?.pinned ? rules.effort : undefined);
  function eligible(m: Model) {
    const visualFit = !visual || (Array.isArray(m.capabilities) &&
      m.capabilities.some(c => ["vision", "visual", "visual_qa"].includes(c)));
    return visualFit && selectable(m, models) && (!fixedModel || m.id === fixedModel) &&
      (!fixedEffort || m.efforts.includes(fixedEffort)) &&
      !deniedBy(rules, m.id, provider) && (!rules?.allowed || rules.allowed.includes(m.id));
  }
  const selected = $derived(models.find(m => m.id === model && eligible(m)));
  const options = $derived<Policy>({ ...(model && { model }), ...(effort && { effort }) });
  const localProblem = $derived.by(() => {
    if (!usable) return "Choose an available account.";
    if (legacy) return /fable/i.test(model) ? "This model is disabled." : "";
    if (!data) return "";
    if (visual && (model || fixedModel) && !models.some(m => m.id === (model || fixedModel) && eligible(m))) {
      return "Choose an eligible model with visual input support or turn off visual work.";
    }
    if ((fixedModel || fixedEffort || rules?.allowed) && !models.some(eligible)) return "No model satisfies the destination constraints.";
    if (model && !selected) return "Model unavailable or conflicts with destination constraints.";
    if (fixedEffort && cloud) return "Cloud workers cannot apply the pinned effort.";
    if (cloud && data.inherited_effort) return "Cloud workers cannot apply inherited effort.";
    if (fixedEffort && effort && effort !== fixedEffort) return "This destination pins a different effort.";
    if (effort && cloud) return "Cloud workers cannot override effort. Select inherited effort to continue.";
    if (effort && !selected?.efforts.includes(effort)) return "Choose a supported effort or inherit.";
    return "";
  });
  const problem = $derived.by(() => {
    if (localProblem || legacy || !data) return localProblem;
    if (error) return "Preview failed. Retry or clear the selection.";
    if (decision && cloud && decision.effort) return "Cloud launches cannot apply the previewed effort.";
    return decision ? decisionProblem(decision, { model: model || fixedModel, effort: effort || fixedEffort }, models.filter(eligible)) : "";
  });
  $effect(() => { blocked = (!legacy && (!data || (!threadId && !decision))) || !!problem || previewing; });

  $effect(() => onCoverageExpiry(models, () => reload++));

  // Never carry a selection between two accounts, even on the same backend.
  $effect(() => {
    void accountId; void provider; void projectId; void threadId;
    model = effort = "";
  });
  $effect(() => {
    void reload;
    let active = true;
    error = "";
    data = decision = undefined;
    previewing = false;
    if (accountId && nativeRouting && usable) {
      void getRouting(scope, accountId, threadId ? undefined : cloud).then(value => {
        if (active) data = value;
      }, e => {
        if (active) error = String(e);
      });
    }
    return () => { active = false; request++; };
  });
  $effect(() => {
    void model; void effort; void cloud; void visual;
    void accountId; void projectId; void provider;
    request++;
    if (data) error = "";
    decision = undefined;
    previewing = false;
    // Only Rust knows the effective risk and quality floor. A locally
    // compatible model still needs a current launch decision.
    if (!threadId && data && !localProblem) untrack(() => void preview());
  });

  async function preview() {
    if (!data || !provider || previewing) return;
    const token = ++request;
    previewing = true;
    error = "";
    decision = undefined;
    try {
      // The backend applies stored policy. Only picker values are explicit.
      const result = await previewRouting(scope, provider, model ? options : undefined, accountId,
        { ...(!threadId && { cloud }), ...(visual && { task: { visual } }) });
      if (token === request) decision = result;
    } catch (e) {
      if (token === request) error = String(e);
    } finally {
      if (token === request) previewing = false;
    }
  }
</script>

{#if legacy}
  <div>
    <input id="tm" type="text" placeholder="model (optional)" bind:value={model} aria-label="Model" />
    {#if nativeRouting}<div class="small muted">Routing is unavailable in this build. Using the existing model field.</div>{/if}
    {#if usable && problem}<div class="error-box small" role="alert">{problem}</div>{/if}
  </div>
{:else}
  <div class="picker">
    <div class="row">
      <select id="tm" aria-label="Model" bind:value={model} disabled={!data}>
        <option value="">Use defaults</option>
        {#each models as m}
          {@const disabled = !eligible(m)}
          <option value={m.id} {disabled}>{m.id}{disabled ? " (unavailable)" : ""}</option>
        {/each}
      </select>
      {#if !threadId}
        <label class="row small">Effort
          <select bind:value={effort} disabled={!model && !effort}>
            <option value="">Inherit</option>
            {#if effort && !selected?.efforts.includes(effort)}<option value={effort} disabled>{effort} (unsupported)</option>{/if}
            {#each selected?.efforts ?? [] as level}<option value={level} disabled={cloud || (!!fixedEffort && fixedEffort !== level)}>{level}</option>{/each}
          </select>
        </label>
      {/if}
      <button type="button" class="small" disabled={!data || previewing || (!!problem && !decision && !error)} onclick={preview}>Preview route</button>
    </div>
    {#if error}
      <div class="small" role="alert">{error} <button type="button" onclick={() => reload++}>Reload models</button></div>
    {:else if !usable}
      <span class="small muted">Choose an available account.</span>
    {:else if !data}
      <span class="small muted" role="status">Checking available models…</span>
    {:else}
      <span class="small muted">{!models.some(eligible) ? "No verified model choices for this account. " : ""}Standard speed · {threadId ? "effort follows routing" : cloud ? "no cloud effort override" : "effort is independent of speed"}</span>
    {/if}
    {#if previewing}
      <span class="small muted" role="status">Checking route…</span>
    {:else if decision}
      <RoutingDecision {decision} {problem} />
      {#if threadId}<span class="small muted">Agent previews can reflect the current account and explicit thread model. The switch checks the destination account.</span>{/if}
      {#if threadId || model || effort}
        <button type="button" class="ghost small" onclick={() => { model = effort = ""; decision = undefined; }}>Clear preview and use defaults</button>
      {/if}
    {:else if usable && problem}
      <div class="error-box small" role="alert">{problem}</div>
    {/if}
  </div>
{/if}

<style>
  .picker { min-width: 0; display: grid; gap: 5px; overflow-wrap: anywhere; }
  .row { flex-wrap: wrap; }
  input, select { width: auto; max-width: min(100%, 230px); }
</style>
