<script lang="ts">
  import { onMount } from "svelte";
  import { app } from "./lib/state.svelte";
  import Sidebar from "./lib/Sidebar.svelte";
  import RightPane from "./lib/RightPane.svelte";
  import QuickSwitcher from "./lib/QuickSwitcher.svelte";
  import Ask from "./views/Ask.svelte";
  import Settings from "./views/Settings.svelte";
  import CheckSetup from "./views/CheckSetup.svelte";
  import Artifacts from "./views/Artifacts.svelte";
  import ArtifactPreview from "./lib/ArtifactPreview.svelte";
  import SandboxSelfTest from "./lib/SandboxSelfTest.svelte";
  import { artifacts } from "./lib/artifacts.svelte";
  import { api } from "./lib/api";
  import UpdateBanner from "./lib/UpdateBanner.svelte";
  import { updates } from "./lib/updates.svelte";
  import { projects } from "./lib/projects.svelte";
  import ProjectForm from "./views/ProjectForm.svelte";
  import ProjectChat from "./views/ProjectChat.svelte";
  import NewThread from "./views/NewThread.svelte";
  import ThreadView from "./views/ThreadView.svelte";
  import Files from "./views/Files.svelte";
  import BoardView from "./views/BoardView.svelte";
  import ProjectGroup from "./views/ProjectGroup.svelte";
  import Visuals from "./views/Visuals.svelte";

  const currentProject = $derived(
    app.view.kind === "project" ? projects.list.find((p) => p.id === (app.view as { id: string }).id) ?? null : null,
  );

  // A pop-out window shows only one artifact.
  const popoutId = location.hash.match(/^#\/popout\/artifact\/([0-9a-f-]{36})$/)?.[1] ?? null;
  let selftest = $state<string | null>(null);

  onMount(() => {
    if (popoutId) {
      void app.load();
      return;
    }
    void app.load();
    void artifacts.load();
    void updates.load();
    void api.selftestMode().then((m) => (selftest = m)).catch(() => {});
  });

  function onKey(e: KeyboardEvent) {
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      app.switcherOpen = !app.switcherOpen;
    }
  }
</script>

<svelte:window onkeydown={onKey} />

{#if popoutId}
  <div class="popout"><ArtifactPreview id={popoutId} popout /></div>
{:else}
{#if selftest}<SandboxSelfTest control={selftest === "sandbox-control"} />{/if}
<div class="shell" class:no-right={!app.rightOpen}>
  <Sidebar />
  <main class="centre">
    <UpdateBanner />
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
    {:else if app.view.kind === "artifacts"}
      <Artifacts />
    {:else if app.view.kind === "project_new"}
      <ProjectForm />
    {:else if app.view.kind === "thread"}
      <ThreadView id={app.view.id} />
    {:else if app.view.kind === "project" && currentProject}
      {#key currentProject.id + app.view.section}
        {#if app.view.section === "settings"}<ProjectForm project={currentProject} />
        {:else if app.view.section === "new_thread"}<NewThread project={currentProject} issue={app.view.issue ?? null} />
        {:else if app.view.section === "board"}<BoardView project={currentProject} />
        {:else if app.view.section === "group" && app.view.chat}<ProjectGroup chatId={app.view.chat} />
        {:else if app.view.section === "visuals"}<Visuals project={currentProject} />
        {:else if app.view.section === "files"}<Files project={currentProject} />
        {:else if app.view.section === "artifacts"}<Artifacts projectId={currentProject.id} />
        {:else}<ProjectChat project={currentProject} />{/if}
      {/key}
    {/if}
  </main>
  {#if app.rightOpen}
    <RightPane />
  {/if}
</div>

{#if app.switcherOpen}
  <QuickSwitcher />
{/if}
{/if}

<style>
  .popout { height: 100vh; padding: 12px 16px; }
  .shell { display: grid; grid-template-columns: 240px minmax(0, 1fr) auto; height: 100vh; }
  .centre { position: relative; min-width: 0; overflow: hidden; }
  .banner { margin: 8px 12px 0; }
  .show-right { position: absolute; right: 8px; top: 8px; z-index: 3; }
</style>
