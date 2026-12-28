<script lang="ts">
  import type { Project } from "../lib/api.svelte";
  import Workspace from "../lib/workers/Workspace.svelte";
  let { project }: { project: Project } = $props();
</script>

{#key project.id}
  <Workspace projectId={project.id} />
{/key}
