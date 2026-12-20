<script lang="ts">
  import { api, isRemote } from "./api.svelte";
  import { app } from "./state.svelte";
  import { getRouting, nativeRouting, onCoverageExpiry, type Model } from "./orchestration";

  let { changed }: { changed: () => void } = $props();
  const desktop = nativeRouting && !isRemote;
  const accounts = $derived(app.accounts);
  let accountId = $state("");
  let transport = $state<"local" | "cloud">("local");
  let model = $state("");
  let expires = $state("");
  let covered = $state(false);
  let current = $state(false);
  let specialties = $state<string[]>([]);
  let efforts = $state<string[]>([]);
  let contextWindow = $state<number>();
  let reference = $state("");
  const extra = $derived(!!specialties.length || !!efforts.length || contextWindow != null);
  let rows = $state.raw<Model[]>([]);
  let loading = $state(false);
  let saving = $state(false);
  let error = $state("");
  let message = $state("");
  let revision = $state(0);
  const account = $derived(accounts.find(a => a.id === accountId));
  const incomplete = $derived((extra && !reference.trim()) || (account?.kind === "claude" && !efforts.length) ||
    (contextWindow != null && (!Number.isSafeInteger(contextWindow) || contextWindow <= 0)));
  const selected = $derived(rows.find(m => m.id === model && m.account_id === accountId && m.transport === transport));
  const active = $derived(selected?.billing_source === "owner" && !!selected.expires_at_ms);
  const signedOut = $derived(account && app.accountHealth(account.id) === "signed_out");
  const expiry = $derived(Date.parse(expires));
  const automatic = $derived(!selected?.legacy && !selected?.superseded);

  $effect(() => {
    void accountId; void transport;
    message = "";
  });
  $effect(() => {
    const id = account?.id;
    const provider = account?.kind;
    const destination = transport;
    void revision;
    model = error = "";
    rows = [];
    loading = false;
    if (!desktop || !id || !provider) return;
    let live = true;
    loading = true;
    // Read the catalog without policy constraints so coverage can always be revoked.
    void getRouting({ scope: "provider", provider }, undefined, destination === "cloud").then(data => {
      if (live) rows = data.models.filter(m => m.account_id === id && m.provider === provider &&
        m.transport === destination && m.source === (provider === "codex" ? "codex:model/list" : "claude:init") && m.can_confirm === true &&
        !/fable/i.test(m.id) && !m.fable && !m.paid && !m.requires_credits && !m.extra_usage &&
        !m.requires_extra_usage && m.subscription_included !== false);
    }, e => { if (live) error = String(e); }).finally(() => { if (live) loading = false; });
    return () => { live = false; };
  });
  $effect(() => {
    void selected; void signedOut;
    specialties = [];
    efforts = [];
    contextWindow = undefined;
    reference = "";
    covered = current = false;
    expires = "";
  });
  $effect(() => onCoverageExpiry(rows, () => { revision++; changed(); }));

  async function write(action: "confirm" | "revoke") {
    if (!desktop || !account || !selected || loading || saving) return;
    if (action === "confirm" && (!covered || incomplete || signedOut || !(expiry > Date.now()))) {
      error = "Confirm coverage and choose a future expiry.";
      return;
    }
    const scope = { provider: account.kind, account_id: account.id, model: selected.id, transport };
    message = "";
    saving = true;
    error = "";
    try {
      await api.orchestrationSubscription(action === "revoke" ? { ...scope, action } :
        { ...scope, action, subscription_only: true, expires_at_ms: expiry, current_generation: automatic && current,
          ...(specialties.length && { capabilities: [...specialties] }),
          ...(efforts.length && { efforts: [...efforts] }),
          ...(contextWindow != null && { context_window: contextWindow }),
          ...(extra && { evidence_ref: reference.trim() }) });
      message = (action === "confirm" ? "Confirmed" : "Revoked") + " · " + scope.account_id + " · " + scope.model + " · " + scope.transport;
      revision++;
      changed();
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
  }
</script>

{#if desktop}
  <details class="card">
    <summary>Model subscription coverage</summary>
    <p class="small">Discovery identifies models only. Confirm coverage only if you verified that this account can use the model here without credits, overage or other charges. Leave it unknown if unsure.</p>
    <fieldset disabled={saving}>
      <div class="row">
        <label>Account
          <select aria-label="Coverage account" bind:value={accountId} onchange={e => { if (accounts.find(a => a.id === e.currentTarget.value)?.kind !== "codex") transport = "local"; }}>
            <option value="">Choose an account</option>
            {#each accounts as a (a.id)}<option value={a.id}>{a.kind} · {a.name} · {a.id}</option>{/each}
          </select>
        </label>
        <label>Transport
          <select aria-label="Coverage transport" bind:value={transport}>
            <option value="local">Local</option><option disabled={account?.kind !== "codex"} value="cloud">Codex cloud</option>
          </select>
        </label>
        <label>Model
          <select aria-label="Coverage model" bind:value={model} disabled={!rows.length}>
            <option value="">Choose a discovered model</option>
            {#each rows as row}<option value={row.id}>{row.id}{row.billing_source === "owner" ? " · confirmed" : ""}</option>{/each}
          </select>
        </label>
      </div>
      {#if loading}
        <span role="status">Reading local evidence…</span>
      {:else if selected && account}
        <div class="small">{account.kind} · {account.name} ({account.id}) · {selected.id} · {transport} · all projects</div>
        <div class="small muted">Discovery source · {selected.source} · Coverage source · {active ? "owner" : "unknown"}</div>
        <div class="small muted">
          Efforts · {selected.efforts.join(", ") || "unknown"} ({selected.effort_source ?? "unknown"}) ·
          Context · {selected.context_window ?? "unknown"} ({selected.context_source ?? "unknown"})
          {#each Object.entries(selected.capability_sources ?? {}) as [name, source]} · {name} ({source}){/each}
          {#if selected.evidence_ref}<div>Owner reference · {selected.evidence_ref}</div>{/if}
        </div>
        {#if active}
          <div class="small">Expires {new Date(selected.expires_at_ms!).toLocaleString()} · {selected.auto ? "Current generation confirmed by owner" : "Explicit selections only"}</div>
          <button type="button" onclick={() => write("revoke")}>Revoke coverage</button>
        {:else if signedOut}
          <span class="small">This account is signed out.</span>
        {:else}
          <label>Expires (local time) <input type="datetime-local" aria-label="Coverage expiry" bind:value={expires} /></label>
          <label class="check"><input type="checkbox" bind:checked={covered} /> I verified subscription-only coverage for this exact account, model and transport.</label>
          {#if automatic}
            <label class="check"><input type="checkbox" bind:checked={current} /> I also verified this is a current-generation model for automatic routing.</label>
          {/if}
          {#if account.kind === "claude"}
            <strong class="small">Verified local Claude efforts (choose at least one)</strong>
            <div class="row">{#each ["low","medium","high","max"] as e}
              <label class="check"><input type="checkbox" value={e} bind:group={efforts} />{e}</label>
            {/each}</div>
          {/if}
          <span class="small">Optional owner evidence · Select only capabilities verified for this model. Architecture, leadership and complex engineering qualify for higher quality floors.</span>
          <div class="row">
            {#each ["coding","review","testing","complex_engineering","architecture","leadership", ...(account.kind === "claude" ? ["vision"] : [])] as skill}
              <label class="check"><input type="checkbox" value={skill} bind:group={specialties} />{skill.replaceAll("_", " ")}</label>
            {/each}
          </div>
          <label>Verified context limit (tokens) <input type="number" min="1" step="1" bind:value={contextWindow} /></label>
          {#if extra}
            <label>Evidence reference (local report or documentation, no secrets)
              <input type="text" aria-label="Evidence reference" maxlength="256" bind:value={reference} />
            </label>
          {/if}
          <button type="button" disabled={!covered || incomplete || !(expiry > Date.now())} onclick={() => write("confirm")}>Confirm coverage</button>
        {/if}
      {:else if account && !rows.length && !error}
        <span class="small muted">{account.kind === "claude" ? "No exact model ID observed in an existing Claude session." : "No eligible models in the last account refresh."}</span>
      {/if}
      {#if message}<span class="small" role="status">{message}</span>{/if}
      {#if error}<span class="error-box small" role="alert">{error}</span>{/if}
      {#if account}<button type="button" class="ghost small" disabled={loading} onclick={() => revision++}>Reload evidence</button>{/if}
    </fieldset>
  </details>
{/if}

<style>
  details { margin-bottom: 16px; overflow-wrap: anywhere; }
  summary { cursor: pointer; font-weight: 600; }
  fieldset { display: grid; gap: 10px; border: 0; padding: 0; margin: 0; min-width: 0; }
  .row { flex-wrap: wrap; }
  label, select { max-width: 100%; min-width: 0; }
  button { justify-self: start; }
</style>
