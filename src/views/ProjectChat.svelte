<script lang="ts">
  import type { Project } from "../lib/api.svelte";
  import ProjectTimeline from "./ProjectTimeline.svelte";
  let { project }: { project: Project } = $props();
</script>

{#key project.id}
  <ProjectTimeline {project} />
{/key}
