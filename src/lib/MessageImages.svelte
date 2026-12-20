<script lang="ts">
  import ChatImage from "./ChatImage.svelte";
  import type { ImageScope } from "./chatImage";
  let { ids, scope }: { ids?: string[]; scope: ImageScope } = $props();
</script>
{#if Array.isArray(ids) && ids.length}
  <div class="imgs">
    {#each ids as id, i (JSON.stringify([scope, id, i]))}
      <ChatImage {id} {scope} />
    {/each}
  </div>
{/if}
<style>
  .imgs { display: flex; flex-wrap: wrap; gap: 6px; margin: 4px 0; }
</style>
