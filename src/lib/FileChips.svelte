<script lang="ts">
  // Text files of a message: before it is sent (removable) and in the chat afterwards.
  import type { SentFile } from "./api.svelte";
  let { files, onRemove }: { files?: SentFile[]; onRemove?: (index: number) => void } = $props();
</script>
{#if files?.length}
  <div class="files">
    {#each files as f, i}
      <span class="file" title={f.name}>
        <span class="name">{f.name}</span>
        <span class="small muted">{f.chars.toLocaleString("en-US")} characters</span>
        {#if onRemove}<button type="button" class="ghost" onclick={() => onRemove(i)} aria-label="Remove {f.name}" title="Remove">×</button>{/if}
      </span>
    {/each}
  </div>
{/if}
<style>
  .files { display: flex; flex-wrap: wrap; gap: 6px; margin: 4px 0; min-width: 0; max-width: 100%; }
  .file { display: inline-flex; align-items: center; gap: 8px; min-width: 0; max-width: 100%; padding: 5px 10px; border: 1px solid var(--border); border-radius: 8px; background: var(--surface); }
  .name { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; }
  .small { flex: none; white-space: nowrap; }
  .file button { flex: none; min-height: 0; padding: 0 6px; line-height: 1.4; }
</style>
