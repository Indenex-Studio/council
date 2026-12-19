<script lang="ts">
  import type { ImageDraft } from "./images.svelte";
  let { draft, disabled }: { draft: ImageDraft; disabled: boolean } = $props();
  let picker = $state<HTMLInputElement>();
</script>
{#key draft}
  <input type="file" accept="image/*" multiple hidden bind:this={picker} onchange={(e) => {
    const files = Array.from(e.currentTarget.files ?? []);
    if (files.length && !disabled) void draft.attach(files);
    e.currentTarget.value = "";
  }} />
{/key}
<button class="ghost attach" onclick={() => picker?.click()} {disabled} title="Attach images" aria-label="Attach images">📎</button>
<style>
  .attach { padding: 4px 8px; }
</style>
