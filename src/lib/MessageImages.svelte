<script lang="ts">
  import { visualUrl } from "./api.svelte";
  let { ids }: { ids?: string[] } = $props();
</script>
{#if ids?.length}
  <div class="imgs">
    {#each ids as id}
      <a href={visualUrl(id)} target="_blank" rel="noreferrer"><img src={visualUrl(id)} alt="Pasted" loading="lazy" /></a>
    {/each}
  </div>
{/if}
<style>
  .imgs { display: flex; flex-wrap: wrap; gap: 6px; margin: 4px 0; }
  .imgs img { max-height: 220px; max-width: 100%; border-radius: 6px; border: 1px solid var(--border); display: block; }
</style>
