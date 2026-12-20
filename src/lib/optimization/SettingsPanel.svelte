<script lang="ts">
  import { onDestroy } from "svelte";
  import { api, inTauri } from "../api.svelte";
  import Dashboard from "./Dashboard.svelte";
  import type { OptimizationSnapshot } from "./types";

  let snapshot = $state.raw<OptimizationSnapshot | null>(null);
  let loading = $state(false);
  let message = $state("");
  let disposed = false;
  let expiry: ReturnType<typeof setTimeout> | undefined;

  function expire() {
    snapshot = null;
    message = "Snapshot expired. Refresh to see current observations.";
  }

  async function refresh() {
    if (!inTauri || loading) return;
    loading = true;
    message = "";
    clearTimeout(expiry);
    snapshot = null;
    try {
      const next = await api.optimizationSnapshot();
      if (disposed || !next) return;
      // A device may have been sampled before the project capture. Expire
      // the view at the earlier deadline. This timer never requests data.
      const now = Date.now();
      const captured = next.captured_at_ms;
      if (captured == null || captured <= 0 || captured > now) return;
      const oldest = (next.devices ?? []).reduce((time, device) =>
        device.freshness === "fresh" && device.observed_at_ms != null
          ? Math.min(time, device.observed_at_ms) : time, captured);
      // The bridge treats exactly 30 seconds as fresh.
      const remaining = oldest + 30_001 - now;
      if (remaining <= 0) return expire();
      snapshot = next;
      expiry = setTimeout(expire, remaining);
    } catch {
      // IPC errors can contain system details. Never display them verbatim.
      if (!disposed) message = "Couldn’t read the snapshot. Try again.";
    } finally {
      if (!disposed) loading = false;
    }
  }

  onDestroy(() => {
    disposed = true;
    clearTimeout(expiry);
  });
</script>

{#if inTauri}
  <div class="controls">
    <p class="small muted">
      Project numbers hide names and paths. Running counts workers recorded as starting, working or waiting for you.
      Each refresh samples this computer once. CPU usage needs two samples within 30 seconds.
    </p>
    <button type="button" class="primary" onclick={refresh} disabled={loading}>
      {loading ? "Reading…" : "Refresh snapshot"}
    </button>
  </div>
  {#if message}<p class="small muted" role="status">{message}</p>{/if}
  <Dashboard {snapshot} />
{/if}

<style>
  .controls { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; margin-bottom: 16px; }
  .controls p { flex: 1 1 18rem; margin: 0; }
</style>
