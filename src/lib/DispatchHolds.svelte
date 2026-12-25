<script lang="ts">
  import { api, backendLabel, isRemote, type DispatchHold } from "./api.svelte";
  import { app } from "./state.svelte";
  import { nativeRouting } from "./orchestration";

  const desktop = nativeRouting && !isRemote;
  let rows = $state.raw<DispatchHold[]>([]);
  let total = $state(0);
  let next = $state<number | null>(null);
  let selected = $state.raw<DispatchHold | null>(null);
  let understood = $state(false);
  let loading = $state(false);
  let saving = $state(false);
  let error = $state("");
  let message = $state("");
  let request = 0;

  const project = (h: DispatchHold) => h.project_name ?? "Removed project";
  const name = (h: DispatchHold) => h.title ?? h.next_action.replace(/^Start authorized thread /, "Worker ");
  const account = (h: DispatchHold) => app.accounts.find(a => a.id === h.account_id)?.name ?? h.account_id;
  const site = (h: DispatchHold) => h.provider === "claude" ? "claude.ai/code" : "chatgpt.com/codex";

  function inspect(h: DispatchHold | null) {
    selected = h;
    understood = false;
    message = "";
  }
  // Every reload drops the inspected hold, so consent never moves to newer state.
  async function load(after: number | null = null) {
    const id = ++request;
    loading = true;
    selected = null;
    understood = false;
    try {
      const page = await api.orchestrationHolds(after);
      if (id !== request) return;
      rows = after == null ? page.holds : [...rows, ...page.holds];
      total = page.total;
      next = page.next;
    } catch (e) {
      if (id === request) error = String(e);
    } finally {
      if (id === request) loading = false;
    }
  }
  function reload() {
    error = message = "";
    void load();
  }
  async function acknowledge() {
    const h = selected;
    if (!desktop || !h || !understood || loading || saving) return;
    saving = true;
    error = message = "";
    try {
      await api.orchestrationHoldAcknowledge({ hold: h.hold, remote_may_continue: true });
      message = `Reservation released for ${name(h)} in ${project(h)}. Nothing was cancelled, resent or marked complete.`;
    } catch (e) {
      error = String(e);
    } finally {
      saving = false;
    }
    await load();
  }
  $effect(() => {
    if (desktop) void load();
    return () => { request++; };
  });
</script>

{#if desktop}
  <details class="card">
    <summary>Unconfirmed cloud launches{total ? ` (${total})` : ""}</summary>
    <p class="small">Council asked a provider to start these workers but never got confirmation. Each one keeps its files and a queue place reserved until you acknowledge it here. After 45 minutes a worker that is still listed gives up its place by itself and keeps only the files its task named. One you removed keeps both.</p>
    <fieldset disabled={saving}>
      {#each rows as h (h.hold.project + "/" + h.hold.id)}
        <button type="button" class="ghost hold" aria-expanded={selected === h} onclick={() => inspect(selected === h ? null : h)}>
          {project(h)} · {name(h)} <span class="small muted">{h.hold.worker_generation == null ? "worker removed" : h.worker_status}</span>
        </button>
        {#if selected === h}
          <div class="detail">
            <div class="small">{backendLabel(h.provider)} cloud · {account(h)} · {h.hold.phase === "launch_unknown" ? "Launch result unknown" : "Delivery unconfirmed"}</div>
            <div class="small">Reserved files · {h.files?.length ? h.files.map(f => f === "." ? "whole project" : f).join(", ") : "none"}</div>
            <div class="small muted mono">Worker {h.hold.id} · row {h.hold.row} · attempt {h.hold.attempt} · revision {h.hold.revision}</div>
            <p class="small"><strong>The remote work may still be running.</strong> Check {site(h)} first and stop it there if you don't want it. Releasing the reservation lets other workers use these files, so their changes could conflict. It doesn't cancel or resend anything, and it doesn't prove the launch arrived or finished. Workers waiting on this one stay held.</p>
            <label class="check"><input type="checkbox" bind:checked={understood} /> I understand the remote work may continue, and I want to release this reservation.</label>
            <button type="button" disabled={!understood || loading} onclick={acknowledge}>Acknowledge and release</button>
          </div>
        {/if}
      {:else}
        {#if !loading && !error}<span class="small muted">No unconfirmed cloud launches.</span>{/if}
      {/each}
      {#if loading}<span class="small" role="status">Reading reservations…</span>{/if}
      {#if message}<span class="small" role="status">{message}</span>{/if}
      {#if error}<span class="error-box small" role="alert">{error}</span>{/if}
      <div class="row">
        {#if next != null}<button type="button" class="small" disabled={loading} onclick={() => load(next)}>Show more</button>{/if}
        <button type="button" class="ghost small" disabled={loading} onclick={reload}>Reload</button>
      </div>
    </fieldset>
  </details>
{/if}

<style>
  details { margin-top: 16px; overflow-wrap: anywhere; }
  summary { cursor: pointer; font-weight: 600; }
  fieldset { display: grid; gap: 8px; border: 0; padding: 0; margin: 0; min-width: 0; }
  .hold { text-align: left; border: 1px solid var(--border); }
  .detail { display: grid; gap: 6px; padding: 0 10px 8px; }
  .detail p { margin: 4px 0; }
  .detail button { justify-self: start; }
  .check { display: flex; gap: 8px; align-items: center; }
</style>
