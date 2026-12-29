<script lang="ts">
  import WorkerTimeline from "./WorkerTimeline.svelte";
  import FeatureBar from "../lib/FeatureBar.svelte";
  import { app } from "../lib/state.svelte";
  let { id }: { id: string } = $props();
</script>

{#key id}
  <div class="feature-view">
    {#if app.view.kind === "thread"}<FeatureBar {id} projectId={app.view.projectId} />{/if}
    <div class="chat-of"><WorkerTimeline {id} /></div>
  </div>
{/key}

<style>
  .feature-view { height: 100%; display: flex; flex-direction: column; min-height: 0; }
  .chat-of { flex: 1; min-height: 0; }
</style>
