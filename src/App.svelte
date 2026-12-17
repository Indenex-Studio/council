<script lang="ts">
  import { onMount } from "svelte";
  import { app } from "./lib/state.svelte";
  import Sidebar from "./lib/Sidebar.svelte";
  import RightPane from "./lib/RightPane.svelte";
  import QuickSwitcher from "./lib/QuickSwitcher.svelte";
  import Ask from "./views/Ask.svelte";
  import Settings from "./views/Settings.svelte";
  import CheckSetup from "./views/CheckSetup.svelte";

  onMount(() => {
    void app.load();
  });

  function onKey(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      app.switcherOpen = !app.switcherOpen;
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="shell" class:no-right={!app.rightOpen}>
  <Sidebar />
  <main class="centre">
    {#if app.error}
      <div class="error-box small banner">{app.error} <button class="ghost" onclick={() => (app.error = null)}>Dismiss</button></div>
    {/if}
    {#if !app.rightOpen}
      <button class="ghost show-right" onclick={() => (app.rightOpen = true)} title="Show side pane">◧</button>
    {/if}
    {#if app.view.kind === "ask"}
      <Ask />
    {:else if app.view.kind === "settings"}
      <Settings />
    {:else if app.view.kind === "setup"}
      <CheckSetup />
    {/if}
  </main>
  {#if app.rightOpen}
    <RightPane />
  {/if}
</div>

{#if app.switcherOpen}
  <QuickSwitcher />
{/if}

<style>
  .shell { display: grid; grid-template-columns: 240px minmax(0, 1fr) auto; height: 100vh; }
  .centre { position: relative; min-width: 0; overflow: hidden; }
  .banner { margin: 8px 12px 0; }
  .show-right { position: absolute; right: 8px; top: 8px; z-index: 3; }
</style>
