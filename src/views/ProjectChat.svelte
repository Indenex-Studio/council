<script lang="ts">
  import type { Project } from "../lib/api.svelte";
  import ProjectTimeline from "./ProjectTimeline.svelte";
  let { project }: { project: Project } = $props();
</script>

{#key JSON.stringify([project.id, project.coordinator_account_id, project.reviewer_account_id])}
  <ProjectTimeline {project} />
{/key}
