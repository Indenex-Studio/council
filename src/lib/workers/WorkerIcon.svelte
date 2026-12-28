<script lang="ts">
  import { paths, type WorkerIconName } from "./icons";
  let { name, size = 18 }: { name: WorkerIconName; size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
  stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
  <path d={paths[name]} />
</svg>

<style>
  svg { flex: none; vertical-align: middle; }
</style>
