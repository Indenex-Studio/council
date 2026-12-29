<script lang="ts">
  import type { Zoomer } from "./zoomer.svelte";
  let { zoom, disabled = false }: { zoom: Zoomer; disabled?: boolean } = $props();
</script>

<span class="zoom" role="group" aria-label="Zoom">
  <button aria-label="Zoom out" title="Zoom out (−)" disabled={disabled || !zoom.zoomed} onclick={zoom.out}>−</button>
  <button class="level" aria-label="Whole picture" title="Whole picture (0)" disabled={disabled || !zoom.zoomed} onclick={zoom.reset}>{zoom.zoomed ? `${zoom.z.scale.toFixed(1)}×` : "Fit"}</button>
  <button aria-label="Zoom in" title="Zoom in (+)" disabled={disabled || zoom.full} onclick={zoom.in}>+</button>
</span>

<style>
  .zoom { display: inline-flex; align-items: center; gap: 4px; flex: none; }
  button { min-width: 34px; min-height: 34px; padding: 4px 8px; }
  .level { min-width: 56px; font-variant-numeric: tabular-nums; }
</style>
