<script lang="ts">
  import type { Studio } from "../../lib/design/studio.svelte";
  let { studio }: { studio: Studio } = $props();
</script>
<input type="search" aria-label="Search the design" placeholder="Search" title={studio.projectId} style="width:260px" />
