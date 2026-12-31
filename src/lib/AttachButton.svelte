<script lang="ts">
  import type { ImageDraft } from "./images.svelte";
  let { draft, disabled }: { draft: ImageDraft; disabled: boolean } = $props();
  const label = $derived(draft.takesText ? "Attach images or text files" : "Attach images");
  let picker = $state<HTMLInputElement>();
</script>
{#key draft}
  <input type="file" accept={draft.takesText ? undefined : "image/*"} multiple hidden bind:this={picker} onchange={(e) => {
    const files = Array.from(e.currentTarget.files ?? []);
    if (files.length && !disabled) void draft.attach(files);
    e.currentTarget.value = "";
  }} />
{/key}
<button class="ghost attach" onclick={() => picker?.click()} {disabled} title={label} aria-label={label}>📎</button>
<style>
  .attach { padding: 4px 8px; }
</style>
