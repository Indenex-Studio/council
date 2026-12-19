<script lang="ts">
  import { app, type RightTab } from "./state.svelte";
  import { artifacts } from "./artifacts.svelte";
  import ArtifactPreview from "./ArtifactPreview.svelte";
  import WorkersPane from "./WorkersPane.svelte";
  import FilePreview from "./FilePreview.svelte";
  import { projects } from "./projects.svelte";

  let { availableWidth }: { availableWidth?: number } = $props();
  const MIN = 260, MAX = 900;
  function loadWidth(): number {
    try {
      const w = Number(localStorage.getItem("council.rightWidth"));
      return w >= MIN && w <= MAX ? w : 360;
    } catch {
      return 360;
    }
  }
  // Leave 400px for chat on desktop. Below the desktop minimum, share the
  // remaining space until chat reaches 320px. Resizing never writes the preference.
  let preferred = $state(loadWidth());
  const limit = $derived.by(() => {
    if (availableWidth === undefined) return MAX;
    const centre = Math.max(320, Math.min(400, availableWidth - MIN));
    return Math.max(0, Math.min(MAX, availableWidth - centre));
  });
  const width = $derived(Math.min(preferred, limit));
  let dragging = false;

  function startDrag(e: PointerEvent) {
    dragging = true;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
  }
  function onDrag(e: PointerEvent) {
    if (!dragging) return;
    const next = Math.max(MIN, Math.min(limit, window.innerWidth - e.clientX));
    if (next !== width && limit >= MIN) preferred = next;
  }
  function endDrag() {
    dragging = false;
    try {
      localStorage.setItem("council.rightWidth", String(preferred));
    } catch {}
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === "ArrowLeft" && width < limit) preferred = Math.min(limit, width + 20);
    if (e.key === "ArrowRight" && width > MIN) preferred = Math.max(MIN, width - 20);
  }

  const tabs: { id: RightTab; label: string }[] = [
    { id: "workers", label: "Workers" },
    { id: "artifact", label: "Artifact" },
    { id: "file", label: "File" },
  ];
</script>

<aside class="pane" style="width:{width}px">
  <!-- A focusable separator is an interactive widget in ARIA; keyboard arrows resize it. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    class="handle"
    role="separator"
    aria-orientation="vertical"
    aria-label="Resize side pane"
    aria-valuemin={Math.min(MIN, limit)}
    aria-valuemax={limit}
    aria-valuenow={width}
    tabindex="0"
    onpointerdown={startDrag}
    onpointermove={onDrag}
    onpointerup={endDrag}
    onkeydown={onKey}></div>
  <div class="tabs row" role="tablist">
    {#each tabs as t (t.id)}
      <button role="tab" class="tab ghost" aria-selected={app.rightTab === t.id} class:on={app.rightTab === t.id} onclick={() => (app.rightTab = t.id)}>
        {t.label}
      </button>
    {/each}
    <span class="grow"></span>
    <button class="ghost close" title="Hide pane" aria-label="Hide pane" onclick={() => (app.rightOpen = false)}>×</button>
  </div>
  <div class="body">
    {#if app.rightTab === "workers"}
      <WorkersPane />
    {:else if app.rightTab === "artifact"}
      {#if artifacts.openId}
        <ArtifactPreview id={artifacts.openId} />
      {:else}
        <p class="muted small">Open an artifact to preview it here: use “Open as artifact” on a reply, or pick one from Artifacts in the sidebar.</p>
      {/if}
    {:else if projects.openFile}
      <FilePreview projectId={projects.openFile.projectId} name={projects.openFile.name} />
    {:else}
      <p class="muted small">Open a project file to preview it here.</p>
    {/if}
  </div>
</aside>

<style>
  .pane { position: relative; border-left: 1px solid var(--border); background: var(--surface); display: flex; flex-direction: column; min-width: 0; min-height: 0; overflow: hidden; }
  .handle { position: absolute; left: -3px; top: 0; bottom: 0; width: 6px; cursor: col-resize; z-index: 2; }
  .handle:hover, .handle:focus-visible { background: var(--accent); opacity: 0.4; outline: none; }
  .tabs { flex-wrap: wrap; padding: 8px 8px 0; border-bottom: 1px solid var(--border); gap: 2px; }
  .tab { border-radius: 6px 6px 0 0; padding: 6px 12px; border-bottom: 2px solid transparent; }
  .tab.on { border-bottom-color: var(--accent); font-weight: 600; }
  .close { font-size: 18px; padding: 0 8px; }
  .body { padding: 12px 14px; overflow: auto; flex: 1; display: flex; flex-direction: column; min-height: 0; }
</style>
