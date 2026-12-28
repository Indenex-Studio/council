<script lang="ts">
  import type { Project } from "../../lib/api.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  let { studio, project, onclose }: { studio: Studio; project: Project; onclose: () => void } = $props();
</script>
<div class="card">Import for {project.name} ({studio.state.revisions.length}) <button onclick={onclose}>Close</button></div>
