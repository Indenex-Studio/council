<script lang="ts">
  import type { Item } from "./api.svelte";
  let { item }: { item: Item } = $props();
  let card = $derived(item.data?.fileChange?.verified === true ? item.data.fileChange : null);
  let changes = $derived(Array.isArray(card?.changes) ? card.changes : []);
</script>

{#if card}<div class="small muted">Only you can approve this write. Council checks paths again on approval, but another process could replace them before Codex writes.</div>{/if}
{#if card?.root}<div class="small muted">Worktree <code>{card.root}</code></div>{/if}
{#each changes as change}
  <div class="file">
    <strong>{change?.kind?.type ?? "Unknown operation"}</strong>
    <code>{JSON.stringify(change?.path)}</code>
    {#if change?.kind?.movePath != null} → <code>{JSON.stringify(change.kind.movePath)}</code>{/if}
    <pre>{typeof change?.diff === "string" ? change.diff : "No diff supplied"}</pre>
  </div>
{:else}
  <div class="small muted">No matching pending patch was available.</div>
{/each}

<style>
  .file, code { overflow-wrap: anywhere; }
  pre { white-space: pre-wrap; max-height: 22rem; overflow: auto; padding: 8px; background: var(--bg); }
</style>
