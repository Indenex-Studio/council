<script lang="ts">
  import WorkerTimeline from "./WorkerTimeline.svelte";
  let { id }: { id: string } = $props();
</script>

{#key id}
  <WorkerTimeline {id} />
{/key}
