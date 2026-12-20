<script lang="ts">
  import { app } from "./state.svelte";
  import MigrationPreview from "./MigrationPreview.svelte";
  import SubscriptionEvidence from "./SubscriptionEvidence.svelte";
  import RoutingEditor from "./RoutingEditor.svelte";
  import { nativeRouting, type Provider, type RoutingTarget, type Scope } from "./orchestration";

  let { projectId, targets, settings = false }: { settings?: boolean; projectId?: string | null; targets?: RoutingTarget[] } = $props();
  let revision = $state(0);
  let qualifier = $state<Provider | "">("");
  let seat = $state("");
  const target = $derived(targets?.find(t => t.id === seat) ?? targets?.[0]);
  const scope = $derived.by((): Scope => {
    if (target) return { scope: "agent", thread_id: target.id, provider: target.backend, ...(projectId && { project_id: projectId }) };
    if (projectId) return { scope: "project", project_id: projectId, ...(qualifier && { provider: qualifier }) };
    return qualifier ? { scope: "provider", provider: qualifier } : { scope: "global" };
  });
  const account = $derived(app.accounts.find(a => a.id === target?.account_id && a.kind === target.backend));
  const identity = $derived(JSON.stringify([scope, target?.account_id, target?.generation, target?.model]));
</script>

{#if !nativeRouting}
  <p class="small muted">Model routing is available in the Council desktop app.</p>
{:else if targets && !target}
  <p class="small muted">No active seats to configure.</p>
{:else}
  {#if settings}
    <SubscriptionEvidence changed={() => revision++} />
    <MigrationPreview />
  {/if}
  <div class="scope row">
    {#if target}
      <label class="row">Agent
        <select value={target.id} onchange={e => (seat = e.currentTarget.value)}>
          {#each targets ?? [] as t (t.id)}
            <option value={t.id}>{t.label ?? t.kind} · {app.accounts.find(a => a.id === t.account_id)?.name ?? "account unavailable"} ({t.backend})</option>
          {/each}
        </select>
      </label>
    {:else}
      <label class="row">Scope
        <select bind:value={qualifier}>
          <option value="">{projectId ? "This project" : "Global"} · both providers</option>
          <option value="claude">{projectId ? "This project" : "Provider"} · Claude</option>
          <option value="codex">{projectId ? "This project" : "Provider"} · Codex</option>
        </select>
      </label>
    {/if}
  </div>
  {#if target && (!account || app.accountHealth(account.id) === "signed_out")}
    <p role="status">This agent’s account is unavailable.</p>
  {:else}
    {#key identity}
      <RoutingEditor {scope} {target} {revision} />
    {/key}
  {/if}
{/if}

<style>
  .scope { padding-bottom: 12px; border-bottom: 1px solid var(--border); margin-bottom: 12px; }
  label { min-width: 0; }
  select { width: auto; min-width: 0; }
</style>
