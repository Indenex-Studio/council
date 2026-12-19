<script lang="ts">
  import type { Item } from "./api.svelte";

  let { item, worker = false }: { item: Item; worker?: boolean } = $props();
  const roles: Record<string, string> = { coordinator: "Coordinator", reviewer: "Reviewer", worker: "Worker" };
  const outcomes: Record<string, string> = {
    sent: "Queued", failed: "Failed", not_attempted: "Not attempted",
    sending: "Delivery unconfirmed", uncertain: "Delivery unconfirmed",
  };
  const receipts = $derived<Record<string, string>>(worker && item.status
    ? { worker: item.status } : item.data?.delivery ?? {});
</script>

{#if Object.keys(receipts).length}
  <div class="delivery small muted" aria-label="Delivery status" role="status">
    {#each Object.entries(receipts) as [role, status] (role)}
      {@const account = item.data?.recipient_names?.[role]}
      <span class:warn-text={status !== "sent"}>
        {roles[role] ?? role}{account ? " (" + account + ")" : ""} · {outcomes[status] ?? "Delivery unconfirmed"}
      </span>
    {/each}
  </div>
{/if}

<style>
  .delivery { display: flex; flex-wrap: wrap; gap: 2px 14px; margin-top: 5px; overflow-wrap: anywhere; }
</style>
