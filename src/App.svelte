<script lang="ts">
  import { onMount } from "svelte";
  import { innerWidth } from "svelte/reactivity/window";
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
  import { api } from "./lib/api.svelte";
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
  import Knowledge from "./views/Knowledge.svelte";
  import ParkingLot from "./views/ParkingLot.svelte";
  import IndexView from "./views/IndexView.svelte";
  import { isRemote, remoteState } from "./lib/api.svelte";
  import { layout, startRemote } from "./lib/remote.svelte";
  import { installShortcut } from "./lib/voice.svelte";
  import LiveCaption from "./lib/LiveCaption.svelte";
  import SyncBanner from "./lib/SyncBanner.svelte";

  const sidebarWidth = 240;
  const currentProject = $derived(
    app.view.kind === "project" ? projects.list.find((p) => p.id === (app.view as { id: string }).id) ?? null : null,
  );

  // A pop-out window shows only one artifact.
  const popoutId = location.hash.match(/^#\/popout\/artifact\/([0-9a-f-]{36})$/)?.[1] ?? null;
  let selftest = $state<string | null>(null);

  // On a phone: the menu closes when you pick something, and the side pane starts closed.
  $effect(() => {
    void app.view;
    layout.navOpen = false;
  });

  // An open desktop pane must not cover the chat when switching to the phone layout.
  $effect(() => {
    if (layout.narrow) app.rightOpen = false;
  });

  onMount(() => {
    startRemote();
    installShortcut();
    if (popoutId) {
      void app.load();
      return;
    }
    void app.load();
    void artifacts.load();
    void updates.load();
    if (!isRemote) void api.selftestMode().then((m) => (selftest = m)).catch(() => {});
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
{:else if isRemote && remoteState.unpaired}
  <div class="unpaired">
    <h1>Pair this device</h1>
    <p>This browser can reach Council, but it isn't paired yet (or it was removed).</p>
    <p>On your computer, open Council → Settings → Council Remote → <b>Pair a device</b>, then scan the QR code with this device or open the link on it.</p>
  </div>
{:else}
{#if selftest}<SandboxSelfTest control={selftest === "sandbox-control"} />{/if}
<div class="shell" style:--sidebar-width={sidebarWidth + "px"} class:no-right={!app.rightOpen} class:narrow={layout.narrow} class:nav-open={layout.navOpen}>
  {#if layout.narrow}
    <header class="topbar">
      <button class="ghost menu" onclick={() => (layout.navOpen = !layout.navOpen)} aria-label="Menu" aria-expanded={layout.navOpen}>☰</button>
      <strong class="grow">Council</strong>
      {#if remoteState.offline}<span class="small offline">Offline</span>{/if}
      <button class="ghost" onclick={() => (app.rightOpen = !app.rightOpen)} aria-label="Side pane">◧</button>
    </header>
    {#if layout.navOpen}<button class="scrim" aria-label="Close menu" onclick={() => (layout.navOpen = false)}></button>{/if}
  {/if}
  <Sidebar />
  <main class="centre">
    <UpdateBanner />
    <SyncBanner />
    {#if app.error}
      <div class="error-box small banner">{app.error} <button class="ghost" onclick={() => (app.error = null)}>Dismiss</button></div>
    {/if}
    {#if !app.rightOpen && !layout.narrow}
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
    {:else if app.view.kind === "index"}
      {#key app.view.q}<IndexView q={app.view.q ?? ""} />{/key}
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
        {:else if app.view.section === "knowledge"}<Knowledge project={currentProject} />
        {:else if app.view.section === "parking"}<ParkingLot project={currentProject} />
        {:else if app.view.section === "files"}<Files project={currentProject} />
        {:else if app.view.section === "artifacts"}<Artifacts projectId={currentProject.id} />
        {:else}<ProjectChat project={currentProject} />{/if}
      {/key}
    {/if}
  </main>
  {#if app.rightOpen}
    <RightPane availableWidth={layout.narrow || !innerWidth.current ? undefined : innerWidth.current - sidebarWidth} />
  {/if}
</div>

{#if app.switcherOpen}
  <QuickSwitcher />
{/if}
<LiveCaption />
{/if}

<style>
  .popout { height: 100%; padding: 12px 16px; }
  /* 100% of the window (not 100vh: after a maximize WebKitGTK on Wayland can report a stale vh,
     which pushed the bottom of the window under the taskbar). */
  /* One row exactly the window's height: an auto row grows to the tallest column (a long workers list),
     pushing the composer below the window. */
  .shell { display: grid; grid-template-columns: var(--sidebar-width) minmax(0, 1fr) auto; grid-template-rows: minmax(0, 1fr); height: 100%; width: 100%; overflow: hidden; }
  .shell > :global(*) { min-height: 0; }
  .centre { position: relative; min-width: 0; min-height: 0; overflow: hidden; }
  /* Give chat the remaining height below update, sync and error banners. */
  .centre:has(> :global(:is(.chat, .thread, .ask, .group))) { display: flex; flex-direction: column; }
  .banner { margin: 8px 12px 0; }
  .show-right { position: absolute; right: 8px; top: 8px; z-index: 3; }
  .unpaired { max-width: 30rem; margin: 15vh auto; padding: 0 16px; line-height: 1.5; }

  /* Phone: one column; the sidebar slides in from the left, the side pane covers the screen. */
  .shell.narrow { display: flex; flex-direction: column; height: 100dvh; }
  .shell.narrow .centre { flex: 1; min-height: 0; }
  .topbar { display: flex; align-items: center; gap: 8px; padding: 6px 8px; padding-top: max(6px, env(safe-area-inset-top)); border-bottom: 1px solid var(--border); background: var(--sidebar); flex: none; }
  .menu { font-size: 20px; padding: 2px 10px; }
  .offline { color: var(--warn, #d9a33a); }
  .scrim { position: fixed; inset: 0; background: rgb(0 0 0 / 0.45); border: 0; border-radius: 0; z-index: 20; padding: 0; }
  .shell.narrow :global(.sidebar) { position: fixed; top: 0; bottom: 0; left: 0; width: min(300px, 85vw); z-index: 21; transform: translateX(-100%); transition: transform 0.18s ease; padding-top: max(12px, env(safe-area-inset-top)); }
  .shell.narrow.nav-open :global(.sidebar) { transform: none; }
  .shell.narrow :global(.pane) { position: fixed; inset: 0; width: 100vw !important; z-index: 15; padding-top: env(safe-area-inset-top); }
  .shell.narrow :global(.pane .handle) { display: none; }
</style>
