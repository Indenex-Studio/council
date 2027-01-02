<script lang="ts">
  import { app, type RightTab } from "./state.svelte";
  import { artifacts } from "./artifacts.svelte";
  import ArtifactPreview from "./ArtifactPreview.svelte";
  import WorkersPane from "./WorkersPane.svelte";
  import FilePreview from "./FilePreview.svelte";
  import { projects } from "./projects.svelte";
  import Assistant from "../views/Assistant.svelte";

  const DEFAULT = 288;
  const MIN = 260, MAX = 900;
  function loadWidth(): number {
    try {
      const w = Number(localStorage.getItem("council.rightWidth"));
      return w >= MIN && w <= MAX ? w : DEFAULT;
    } catch {
      return DEFAULT;
    }
  }
  let width = $state(loadWidth());
  let dragging = false;

  function startDrag(e: PointerEvent) {
    dragging = true;
    (e.target as HTMLElement).setPointerCapture(e.pointerId);
  }
  function onDrag(e: PointerEvent) {
    if (!dragging) return;
    width = Math.min(MAX, Math.max(MIN, window.innerWidth - e.clientX));
  }
  function endDrag() {
    dragging = false;
    try {
      localStorage.setItem("council.rightWidth", String(width));
    } catch {}
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === "ArrowLeft") width = Math.min(MAX, width + 20);
    if (e.key === "ArrowRight") width = Math.max(MIN, width - 20);
  }

  // A preview gets its tab once there is something in it.
  const tabs = $derived<{ id: RightTab; label: string }[]>([
    { id: "workers", label: "Workers" },
    // Its own page shows the same chat.
    ...(app.view.kind !== "assistant" ? [{ id: "assistant", label: "Assistant" } as const] : []),
    ...(artifacts.openId || app.rightTab === "artifact" ? [{ id: "artifact", label: "Artifact" } as const] : []),
    ...(projects.openFile || app.rightTab === "file" ? [{ id: "file", label: "File" } as const] : []),
  ]);
  const shown = $derived(app.rightTab === "assistant" && app.view.kind === "assistant" ? "workers" : app.rightTab);
  // A chat needs more room than a list.
  const wide = $derived(shown === "assistant" ? Math.max(width, 400) : width);
</script>

<aside aria-label="Activity" class="pane" style="width:{wide}px">
  <!-- A focusable separator is an interactive widget in ARIA; keyboard arrows resize it. -->
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div
    class="handle"
    role="separator"
    aria-orientation="vertical"
    aria-label="Resize side pane"
    aria-valuenow={wide}
    tabindex="0"
    onpointerdown={startDrag}
    onpointermove={onDrag}
    onpointerup={endDrag}
    onkeydown={onKey}></div>
  <div class="tabs row" role="tablist">
    {#each tabs as t (t.id)}
      <button role="tab" class="tab ghost" aria-selected={shown === t.id} class:on={shown === t.id} onclick={() => (app.rightTab = t.id)}>
        {t.label}
      </button>
    {/each}
    <span class="grow"></span>
    <button class="ghost close" title="Hide pane" aria-label="Hide pane" onclick={() => (app.rightOpen = false)}>×</button>
  </div>
  <div class="body" class:chat={shown === "assistant"}>
    {#if shown === "workers"}
      <WorkersPane />
    {:else if shown === "assistant"}
      <Assistant />
    {:else if shown === "artifact"}
      {#if artifacts.openId}
        <ArtifactPreview id={artifacts.openId} />
      {:else}
        <p class="muted small">Open an artifact to preview it here: use “Open as artifact” on a reply, or pick one from Library → Artifacts.</p>
      {/if}
    {:else if projects.openFile}
      <FilePreview projectId={projects.openFile.projectId} name={projects.openFile.name} />
    {:else}
      <p class="muted small">Open a project file to preview it here.</p>
    {/if}
  </div>
</aside>

<style>
  .pane { position: relative; max-width: max(288px, calc(100vw - 640px)); border-left: 1px solid var(--border); background: var(--sidebar); display: flex; flex-direction: column; min-width: 0; min-height: 0; overflow: hidden; }
  .handle { position: absolute; left: -3px; top: 0; bottom: 0; width: 6px; cursor: col-resize; z-index: 2; }
  .handle:hover, .handle:focus-visible { background: var(--accent); opacity: 0.4; outline: none; }
  .tabs { padding: 8px 8px 0; border-bottom: 1px solid var(--border); gap: 2px; }
  .tab { border-radius: 6px 6px 0 0; padding: 6px 8px; border-bottom: 2px solid transparent; }
  .tab.on { border-bottom-color: var(--accent); font-weight: 600; }
  .close { font-size: 18px; padding: 0 8px; }
  .body { padding: 12px 14px; overflow: auto; flex: 1; display: flex; flex-direction: column; min-height: 0; }
  .body.chat { padding: 0; overflow: hidden; }
</style>
