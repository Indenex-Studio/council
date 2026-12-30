<script lang="ts">
  import FileChips from "./FileChips.svelte";
  import ZoomImage from "./ZoomImage.svelte";
  import type { ImageDraft } from "./images.svelte";
  let { draft }: { draft: ImageDraft } = $props();
</script>

{#if draft.attached || draft.adding || draft.imageError}
  <div class="pending" data-pictures>
    {#each draft.pending as p (p.id)}
      <span class="thumb"><ZoomImage src={p.url} alt="To send" /><button class="ghost x" onclick={() => draft.pending = draft.pending.filter(x => x !== p)} aria-label="Remove image" title="Remove">×</button></span>
    {/each}
    <FileChips files={draft.files.map(f => ({ name: f.name, chars: f.text.length }))} onRemove={i => draft.files = draft.files.filter((_, n) => n !== i)} />
    {#if draft.adding}<button class="ghost small" onclick={() => draft.cancelImages()}>Adding… Cancel</button>{/if}
    {#if draft.imageError}<div class="error-box small" role="alert">{draft.imageError} <button class="ghost" onclick={() => draft.imageError = ""}>Dismiss</button></div>{/if}
  </div>
{/if}

<style>
  :global(.card.dragging), :global(.dragging .composer.card) { outline: 2px dashed var(--accent); }
  .pending { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
  .thumb { position: relative; }
  .thumb :global(.zoomable > img) { height: 64px; max-width: 120px; object-fit: cover; border-radius: 6px; border: 1px solid var(--border); display: block; }
  .thumb .x { position: absolute; top: -6px; right: -6px; width: 20px; height: 20px; padding: 0; border-radius: 999px; background: var(--surface); border: 1px solid var(--border); line-height: 1; }
</style>
