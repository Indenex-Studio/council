<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { app, applyCurrentAppearance } from "./lib/state.svelte";
  import type { View } from "./lib/state.svelte";
  import WorkspaceHeader from "./lib/WorkspaceHeader.svelte";
  import Sidebar from "./lib/Sidebar.svelte";
  import RightPane from "./lib/RightPane.svelte";
  import QuickSwitcher from "./lib/QuickSwitcher.svelte";
  import Ask from "./views/Ask.svelte";
  import Assistant from "./views/Assistant.svelte";
  import Settings from "./views/Settings.svelte";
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
  import OrchestrationView from "./views/OrchestrationView.svelte";
  import Workspace from "./lib/workers/Workspace.svelte";
  import ProjectGroup from "./views/ProjectGroup.svelte";
  import Visuals from "./views/Visuals.svelte";
  import Knowledge from "./views/Knowledge.svelte";
  import ReviewDashboard from "./views/ReviewDashboard.svelte";
  import WorkspaceTimeline from "./views/WorkspaceTimeline.svelte";
  import DesignTab from "./views/design/DesignTab.svelte";
  import ParkingLot from "./views/ParkingLot.svelte";
  import IndexView from "./views/IndexView.svelte";
  import { isRemote, remoteState } from "./lib/api.svelte";
  import { layout, startRemote } from "./lib/remote.svelte";
  import { installShortcut } from "./lib/voice.svelte";
  import LiveCaption from "./lib/LiveCaption.svelte";
  import { closeTopLayer, modalOpen, openLayer } from "./lib/layers";
  import { lastIn, RailFocus, viewOf } from "./lib/ui131/continuity";
  import { trail } from "./lib/back.svelte";
  import SyncBanner from "./lib/SyncBanner.svelte";

  $effect(applyCurrentAppearance);
  $effect(() => trail.record());

  const byId = $derived(new Map(projects.list.map(p => [p.id, p])));
  const currentProject = $derived(app.view.kind === "project" ? byId.get(app.view.id) : undefined);

  // A pop-out window shows only one artifact.
  const popoutId = location.hash.match(/^#\/popout\/artifact\/([0-9a-f-]{36})$/)?.[1] ?? null;
  let selftest = $state<string | null>(null);

  // Focus is a layout of a specific mounted conversation, never a route.
  let header = $state<WorkspaceHeader>();
  let focusView = $state.raw<View | null>(null);
  const focused = $derived(focusView === app.view);
  let previous: HTMLElement | null = null;
  let lastProject = $state<string>();
  const projectId = $derived(app.view.kind === "project" ? app.view.id :
    app.view.kind === "thread" ? app.view.projectId : lastProject);

  $effect(() => {
    const v = app.view;
    layout.navOpen = false;
    if (untrack(() => layout.narrow && (app.rightTab === "workers" || app.rightTab === "assistant"))) app.rightOpen = false;
    if (v !== untrack(() => focusView)) {
      previous = null;
      focusView = null;
    }
    if (v.kind === "project" || v.kind === "thread") {
      lastProject = v.kind === "project" ? v.id : v.projectId;
    } else if (v.kind === "ask") lastProject = undefined;
  });

  function conversation(): View {
    const id = projectId;
    if (!id || !byId.has(id)) return { kind: "ask" };
    // A thread or group that was deleted or moved meanwhile is passed over.
    const last = lastIn(id, undefined, at => at.kind === "project" ||
      !!(at.kind === "thread" ? projects.threads : projects.groupChats)[id]?.some(x => x.id === at.id));
    return last ? viewOf(last) : { kind: "project", id, section: "chat" };
  }

  function changeFocus(on: boolean) {
    if (on === focused) return;
    if (on) {
      previous = document.activeElement as HTMLElement;
      focusView = app.view;
      layout.navOpen = false;
    } else {
      focusView = null;
      const target = previous;
      void tick().then(() => {
        if (target?.isConnected && target !== document.body) target.focus({ preventScroll: true });
        else header?.focusTab();
      });
    }
  }

  // An explicit preview request must remain visible even if Focus hid the pane.
  $effect(() => {
    void artifacts.showRequests;
    focusView = null;
  });

  let desktopRight = true;
  $effect(() => {
    if (layout.narrow) {
      desktopRight = untrack(() => app.rightOpen);
      app.rightOpen = false;
      return () => {
        layout.navOpen = false;
        app.rightOpen = desktopRight;
      };
    }
  });

  $effect.pre(() => {
    if (!app.switcherOpen) return;
    const opener = document.activeElement as HTMLElement;
    const closed = openLayer({ close: () => (app.switcherOpen = false) });
    return () => {
      closed();
      void tick().then(() => {
        if (opener?.isConnected && opener !== document.body) opener.focus({ preventScroll: true });
        // The chat that was opened may have taken the keyboard back to its message box.
        else if (document.activeElement === document.body) header?.focusTab();
      });
    };
  });

  // Closing a rail, by whatever means, returns focus to what opened it, or else to its button in the header.
  // These run before the change is drawn, so the focus is still where it was.
  const left = new RailFocus(), right = new RailFocus();
  let leftShown = false, rightShown = untrack(() => app.rightOpen);
  $effect.pre(() => {
    const open = layout.navOpen;
    if (open === leftShown) return;
    leftShown = open;
    if (open) return left.opening();
    const active = document.activeElement;
    // Safari doesn't focus a button that is clicked, so focus can already be nowhere.
    void left.close(active === document.body ? document.body : active?.closest<HTMLElement>("nav.sidebar, .scrim"),
      () => {}, () => header?.railButton("left"));
  });
  $effect.pre(() => {
    const open = app.rightOpen;
    if (open === rightShown) return;
    rightShown = open;
    if (open) right.opening();
    else void right.close(document.activeElement?.closest<HTMLElement>(".pane"), () => {}, () => header?.railButton("right"));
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
    if (popoutId || (isRemote && remoteState.unpaired) || e.defaultPrevented || closeTopLayer(e)) return;
    if (e.key === "Escape" && !e.isComposing && !document.querySelector('dialog[open], [role="dialog"], details.sidebar[open]')) {
      if (focused) changeFocus(false);
      else if (layout.navOpen) layout.navOpen = false;
      else if (layout.narrow && app.rightOpen) app.rightOpen = false;
    }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
      e.preventDefault();
      app.switcherOpen = !app.switcherOpen && !modalOpen();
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
    <p>On your computer, open Council → Settings → Devices → Council Remote → <b>Pair a device</b>, then scan the QR code with this device or open the link on it.</p>
  </div>
{:else}
{#if selftest}<SandboxSelfTest control={selftest === "sandbox-control"} />{/if}
<div class="shell" class:focused class:narrow={layout.narrow} class:nav-open={layout.navOpen} inert={app.switcherOpen}>
  <WorkspaceHeader bind:this={header} {projectId} {focused} {changeFocus} {conversation} />
  {#if layout.narrow && layout.navOpen}
    <button class="scrim" aria-label="Close threads" onclick={() => (layout.navOpen = false)}></button>
  {/if}
  <Sidebar />
  <main class="centre" inert={layout.narrow && (layout.navOpen || (app.rightOpen && !focused))}>
    <div class="banners">
      <UpdateBanner />
      <SyncBanner />
      {#if app.error}
        <div class="error-box small banner">{app.error} <button class="ghost" onclick={() => (app.error = null)}>Dismiss</button></div>
      {/if}
    </div>
    <div class="content">
      {#if app.view.kind === "ask"}
        <Ask />
      {:else if app.view.kind === "assistant"}
        <Assistant />
      {:else if app.view.kind === "settings"}
        <Settings />
      {:else if app.view.kind === "artifacts"}
        <Artifacts />
      {:else if app.view.kind === "index"}
        {#key app.view.q}<IndexView q={app.view.q ?? ""} />{/key}
      {:else if app.view.kind === "project_new"}
        <ProjectForm />
      {:else if app.view.kind === "thread"}
        {#key app.view.id}
          <ThreadView id={app.view.id} />
        {/key}
      {:else if app.view.kind === "project" && currentProject}
        {#key currentProject.id + app.view.section}
          {#if app.view.section === "settings"}<ProjectForm project={currentProject} />
          {:else if app.view.section === "new_thread"}<NewThread project={currentProject} issue={app.view.issue ?? null} />
          {:else if app.view.section === "board"}<BoardView project={currentProject} />
          {:else if app.view.section === "orchestration"}<OrchestrationView project={currentProject} />
          {:else if app.view.section === "group" && app.view.chat}<ProjectGroup chatId={app.view.chat} />
          {:else if app.view.section === "visuals"}<Visuals project={currentProject} open={app.view.visual ?? null} />
          {:else if app.view.section === "knowledge"}<Knowledge project={currentProject} />
          {:else if app.view.section === "parking"}<ParkingLot project={currentProject} />
          {:else if app.view.section === "files"}<Files project={currentProject} />
          {:else if app.view.section === "artifacts"}<Artifacts projectId={currentProject.id} />
          {:else if app.view.section === "map"}<Workspace projectId={currentProject.id} initial="Map" />
          {:else if app.view.section === "review"}<ReviewDashboard project={currentProject} />
          {:else if app.view.section === "design"}<DesignTab project={currentProject} />
          {:else if app.view.section === "timeline"}<WorkspaceTimeline project={currentProject} />
          {:else if app.view.section === "inbox"}<WorkspaceTimeline project={currentProject} tab="inbox" />
          {:else}<ProjectChat project={currentProject} />{/if}
        {/key}
      {/if}
    </div>
  </main>
  {#if app.rightOpen && !focused}
    <RightPane />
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
  /* The rails may be longer than the window. Keep the composer in the content row. */
  .shell { display: grid; grid-template-columns: 240px minmax(0, 1fr) auto; grid-template-rows: auto minmax(0, 1fr); height: 100%; width: 100%; overflow: hidden; }
  .shell > :global(*) { min-height: 0; }
  .shell.focused { grid-template-columns: minmax(0, 1fr); }
  .shell.focused > :global(.sidebar) { display: none; }
  .centre { display: flex; flex-direction: column; position: relative; min-width: 0; min-height: 0; overflow: hidden; }
  .content { flex: 1; min-height: 0; overflow: hidden; container-type: inline-size; }
  /* Main’s legacy chat needs room for its controls. T618 sizes its own named region. */
  .content :global(.chat:has(> .scroll:not([role]))) { max-width: 818px; margin-inline: auto; }
  @container (max-width: 620px) {
    .content :global(.chat:has(> .scroll:not([role]))) { padding: 8px 12px; overflow-y: auto; }
    .content :global(.chat:has(> .scroll:not([role])) > header.row:has(.head)) { flex-wrap: wrap; padding-right: 0; }
    .content :global(.chat:has(> .scroll:not([role])) > header.row .head) { flex-basis: 100%; overflow-wrap: anywhere; }
    .content :global(.chat > .scroll:not([role])) { min-height: 100px; }
  }
  .banners { max-height: 35%; overflow: auto; }
  .banner { margin: 8px 12px 0; }
  .unpaired { max-width: 30rem; margin: 15vh auto; padding: 0 16px; line-height: 1.5; }

  /* Phone: one column; the sidebar slides in from the left, the side pane covers the screen. */
  .shell.narrow { display: flex; flex-direction: column; height: 100dvh; }
  .shell.narrow .centre { flex: 1; min-height: 0; }
  .scrim { position: fixed; inset: 0; background: rgb(0 0 0 / 0.45); border: 0; border-radius: 0; z-index: 20; padding: 0; }
  .shell.narrow > :global(.sidebar) { position: fixed; top: 0; bottom: 0; left: 0; width: min(300px, 85vw); z-index: 21; visibility: hidden; transform: translateX(-100%); transition: transform 0.18s ease; padding-top: max(12px, env(safe-area-inset-top)); }
  .shell.narrow.nav-open > :global(.sidebar) { visibility: visible; transform: none; }
  .shell.narrow :global(.pane) { position: fixed; inset: 0; max-width: none; width: 100vw !important; z-index: 15; padding-top: env(safe-area-inset-top); }
  .shell.narrow :global(.pane .handle) { display: none; }
</style>
