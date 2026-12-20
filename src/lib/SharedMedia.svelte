<script lang="ts">
  import type { Item } from "./api.svelte";
  import VisualThumb from "./VisualThumb.svelte";

  let { item, projectId }: { item: Item; projectId: string } = $props();
</script>

<div class="card imgitem" data-item={item.id}>
  <div class="small muted">{item.label} shared {item.data?.kind === "concept" ? "concept art" : item.data?.kind === "final" ? "the final result" : "a progress update"}</div>
  <VisualThumb id={item.data?.visual} mime={item.data?.mime ?? null} caption={item.text} size={320}
    scope={{ kind: "item", projectId, threadId: item.thread_id, itemId: item.id }} />
  {#if item.text}<div class="small">{item.text}</div>{/if}
</div>

<style>
  .imgitem { display: flex; flex-direction: column; gap: 6px; padding: 10px 12px; align-items: flex-start; }
</style>
