<script lang="ts">
  import { visualUrl } from "./api.svelte";
  import ZoomImage from "./ZoomImage.svelte";
  let { ids }: { ids?: string[] } = $props();
</script>
{#if ids?.length}
  <div class="imgs">
    {#each ids as id}
      <ZoomImage src={visualUrl(id)} alt="Pasted" lazy />
    {/each}
  </div>
{/if}
<style>
  .imgs { display: flex; flex-wrap: wrap; gap: 6px; margin: 4px 0; }
  .imgs :global(.zoomable > img) { max-height: 220px; max-width: 100%; border-radius: 6px; border: 1px solid var(--border); display: block; }
</style>
