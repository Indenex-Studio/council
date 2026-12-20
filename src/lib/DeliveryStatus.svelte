<script lang="ts">
  import type { Item } from "./api.svelte";
  let { item }: { item: Item } = $props();
  const outcomes = $derived(Object.entries(item.data?.delivery ?? { Worker: item.status }));
  const labels: Record<string, string> = {
    sent: "queued", failed: "not sent", sending: "delivery unconfirmed", not_attempted: "not attempted",
  };
</script>
{#if outcomes.some(([, state]) => state && state !== "sent")}
  <div class="small notice" role="status">
    {outcomes.map(([role, state]) => role + " · " + labels[String(state)]).join(" / ")}
  </div>
{/if}
