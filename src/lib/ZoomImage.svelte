<script lang="ts">
  // A picture in the page that opens over the whole window when clicked.
  import ImageViewer from "./ImageViewer.svelte";
  let { src, alt, vector = false, lazy = false, onerror }: {
    src: string; alt: string; vector?: boolean; lazy?: boolean; onerror?: () => void;
  } = $props();
  let open = $state(false);
  let button = $state<HTMLButtonElement>();
</script>

<button bind:this={button} type="button" class="zoomable" title="Open full size" aria-label="Open full size: {alt}" onclick={() => (open = true)}>
  <img {src} {alt} loading={lazy ? "lazy" : undefined} {onerror} />
</button>
{#if open}<ImageViewer {src} {alt} {vector} opener={button} close={() => (open = false)} />{/if}

<style>
  .zoomable, .zoomable:hover { display: block; max-width: 100%; padding: 0; border: 0; border-radius: 6px; background: none; cursor: zoom-in; }
  img { display: block; max-width: 100%; }
</style>
