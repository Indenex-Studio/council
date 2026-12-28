<script lang="ts">
  import type { Project } from "../../lib/api.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  let { studio, project }: { studio: Studio; project: Project } = $props();
</script>

<h2>Progression</h2><p class="muted">{project.name}: {studio.snapshot?.label}</p>
