<script lang="ts">
  import { updates } from "./updates.svelte";
  import { projects } from "./projects.svelte";

  const a = $derived(updates.status?.available ?? null);
  const running = $derived(projects.workers.filter((w) => w.running).length);
</script>

{#if a && updates.dismissed !== a.version}
  <div class="banner row small" role="status">
    <span class="grow">
      <b>Council {a.version} is available</b> (you have {updates.status?.current}).
      {#if running}Updating restarts Council and stops {running} running worker{running === 1 ? "" : "s"}; you can resume them after.{/if}
      {#if updates.error}<span class="err">{updates.error}</span>{/if}
    </span>
    <button class="primary" disabled={updates.busy} onclick={() => updates.install()}>{updates.busy ? "Updating…" : "Update and restart"}</button>
    <button class="ghost" disabled={updates.busy} onclick={() => (updates.dismissed = a.version)}>Later</button>
  </div>
{/if}

<style>
  .banner { gap: 8px; padding: 8px 12px; margin: 8px 12px 0; border: 1px solid var(--accent); border-radius: 8px; background: var(--surface); }
  .err { color: var(--danger, #c33); margin-left: 6px; }
</style>
