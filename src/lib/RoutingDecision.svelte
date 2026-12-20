<script lang="ts">
  import type { Decision } from "./orchestration";

  let { decision, problem }: { decision: Decision; problem: string } = $props();
</script>

<div class="result small" class:blocked={!!problem} role="status">
  <strong>{problem ? "Blocked" : decision.status === "unverified" ? "Unverified" : "Preview"}{decision.provider ? " · " + decision.provider : ""}</strong>
  {#if !problem && decision.status === "selected"}
    <div>{decision.model || "CLI default"} · effort {decision.effort_source === "provider_managed" ? "managed by provider" : decision.effort || "unknown"} · speed {decision.speed || "unknown"}</div>
  {/if}
  {#if problem}<div>{problem}</div>{/if}
  {#if !problem && decision.reason}<div>{decision.reason}</div>{/if}
</div>

<style>
  .result { padding: 8px 12px; background: var(--selected); border-left: 3px solid var(--accent); overflow-wrap: anywhere; }
  .blocked { background: var(--hover); border-color: var(--warn); }
</style>
