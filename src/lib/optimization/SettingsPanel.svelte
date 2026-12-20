<script lang="ts">
  import { onDestroy } from "svelte";
  import { api, inTauri } from "../api.svelte";
  import Dashboard from "./Dashboard.svelte";
  import type { OptimizationSnapshot } from "./types";

  // Optional T208 deadline also covers a balance reset before the usual TTL.
  type DesktopSnapshot = OptimizationSnapshot & { provider_expires_at_ms?: number };
  let snapshot = $state.raw<DesktopSnapshot | null>(null);
  let loading = $state(false);
  let message = $state("");
  let generation = 0;
  let expiry: ReturnType<typeof setTimeout> | undefined;
  // Observations are fresh through exactly 30 seconds.
  const expiresAfterMs = 30_001;

  async function refresh() {
    if (!inTauri || loading) return;
    const started = Date.now();
    const request = ++generation;
    function expire() {
      if (request !== generation) return;
      // Allow a manual retry and invalidate the outstanding reply.
      generation++;
      clearTimeout(expiry);
      loading = false;
      snapshot = null;
      message = "Snapshot expired. Refresh to see current observations.";
    }
    loading = true;
    message = "";
    clearTimeout(expiry);
    snapshot = null;
    expiry = setTimeout(expire, expiresAfterMs);
    try {
      const next: DesktopSnapshot | null = await api.optimizationSnapshot();
      if (request !== generation || !next) return;
      // A delayed response cannot extend the original request deadline.
      // Older observations can only shorten it.
      const now = Date.now();
      const captured = next.captured_at_ms;
      if (now < started || captured == null || captured <= 0 || captured > now) return;
      const oldest = (next.devices ?? []).reduce((time, device) =>
        device.freshness === "fresh" && device.observed_at_ms != null
          ? Math.min(time, device.observed_at_ms) : time, Math.min(started, captured));
      const deadline = next.provider_expires_at_ms ?? oldest + expiresAfterMs;
      if (!Number.isSafeInteger(deadline)) return expire();
      const remaining = Math.min(deadline, oldest + expiresAfterMs) - now;
      if (remaining <= 0 || next.freshness === "stale") return expire();
      // The pending timer may have paused during suspend. Schedule only
      // the time left until the original (or earlier) absolute deadline.
      clearTimeout(expiry);
      expiry = setTimeout(expire, remaining);
      snapshot = next;
    } catch {
      // IPC errors can contain system details. Never display them verbatim.
      if (request === generation) message = "Couldn’t read the snapshot. Try again.";
    } finally {
      if (request === generation) {
        if (!snapshot) clearTimeout(expiry);
        loading = false;
      }
    }
  }

  onDestroy(() => {
    generation++;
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
  {#if snapshot?.providers?.length && snapshot.provider_expires_at_ms != null}
    <p class="small muted">
      A model appears only when all visible runs on the account confirm the same public model.
      Quota shows five-hour account usage shared across projects.
    </p>
  {/if}
  <Dashboard {snapshot} />
{/if}

<style>
  .controls { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; margin-bottom: 16px; }
  .controls p { flex: 1 1 18rem; margin: 0; }
</style>
