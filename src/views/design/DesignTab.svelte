<script lang="ts">
  // Loads the Design Studio when it is first opened, so that starting Council never waits for it.
  import type { Project } from "../../lib/api.svelte";

  let { project, load = () => import("./DesignStudio.svelte") }: { project: Project; load?: () => Promise<typeof import("./DesignStudio.svelte")> } = $props();
  // svelte-ignore state_referenced_locally
  let studio = $state.raw(load());
</script>

{#await studio}
  <p role="status">Opening the Design Studio…</p>
{:then { default: DesignStudio }}
  <DesignStudio {project} />
{:catch}
  <p role="alert">The Design Studio couldn't be loaded. If Council was just updated, reload this page. <button onclick={() => (studio = load())}>Try again</button> <button onclick={() => location.reload()}>Reload</button></p>
{/await}

<style>
  p { padding: 28px; color: var(--muted); }
</style>
