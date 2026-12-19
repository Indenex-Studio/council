<script lang="ts">
  import { updates } from "./updates.svelte";
  import { projects } from "./projects.svelte";

  const s = $derived(updates.status);
  // Installed and waiting for a restart (usual case), or found but not installed (automatic updates off).
  const version = $derived(s?.ready ?? s?.available?.version ?? null);
  const running = $derived(projects.workers.filter((w) => w.running).length);
</script>

{#if s && version && updates.dismissed !== version}
  <div class="banner row small" role="status">
    <span class="grow">
      {#if s.ready}
        <b>Council {s.ready} is installed.</b> It starts next time you open Council, or restart now.
      {:else if s.installing}
        <b>Installing Council {version}…</b>
      {:else}
        <b>Council {version} is available</b> (you have {s.current}).
      {/if}
      <!-- Reserve the warning's line breaks while the worker list loads or changes. -->
      <span class:reserved={!running}>Restarting stops {running} running worker{running === 1 ? "" : "s"}; you can resume them after.</span>
      {#if updates.error}<span class="err">{updates.error}</span>{/if}
    </span>
    <button class="primary" disabled={updates.busy || s.installing} onclick={() => updates.install()}>{updates.busy ? "Restarting…" : s.ready ? "Restart now" : "Update and restart"}</button>
    <button class="ghost" disabled={updates.busy} onclick={() => (updates.dismissed = version)}>Later</button>
  </div>
{/if}

<style>
  .banner { gap: 8px; padding: 8px 12px; margin: 8px 12px 0; border: 1px solid var(--accent); border-radius: 8px; background: var(--surface); }
  .reserved { visibility: hidden; }
  .err { color: var(--danger, #c33); margin-left: 6px; }
</style>
