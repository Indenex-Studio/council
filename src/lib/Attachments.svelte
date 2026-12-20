<script lang="ts">
  import type { ImageDraft } from "./images.svelte";
  let { draft, canAttach }: { draft: ImageDraft; canAttach: boolean } = $props();
</script>

{#if (canAttach && draft.pending.length) || draft.adding || draft.imageError}
  <div class="pending">
    {#each canAttach ? draft.pending : [] as p (p.id)}
      <span class="thumb">
        {#if p.failed}
          <button class="ghost small" onclick={() => p.failed = false}>Retry preview</button>
        {:else}
          <img src={p.url} alt="To send" onerror={() => p.failed = true} />
        {/if}
        <button class="ghost x" onclick={() => draft.pending = draft.pending.filter(x => x !== p)} aria-label="Remove image" title="Remove">×</button>
      </span>
    {/each}
    {#if draft.adding}<button class="ghost small" onclick={() => draft.cancelImages()}>Adding… Cancel</button>{/if}
    {#if draft.imageError}<div class="error-box small" role="alert">{draft.imageError} <button class="ghost" onclick={() => draft.imageError = ""}>Dismiss</button></div>{/if}
  </div>
{/if}

<style>
  :global(.card.dragging) { outline: 2px dashed var(--accent); }
  .pending { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .thumb { position: relative; }
  .thumb img { height: 64px; max-width: 120px; object-fit: cover; border-radius: 6px; border: 1px solid var(--border); display: block; }
  .thumb .x { position: absolute; top: -6px; right: -6px; width: 20px; height: 20px; padding: 0; border-radius: 999px; background: var(--surface); border: 1px solid var(--border); line-height: 1; }
</style>
