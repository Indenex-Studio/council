<script lang="ts">
  // One picture over the whole window. It opens at a size that fits the window.
  import { untrack } from "svelte";
  import { openLayer } from "./layers";
  import { opening, type Box } from "./zoom";
  import { Zoomer } from "./zoomer.svelte";
  import ZoomControls from "./ZoomControls.svelte";

  let { src, alt = "", caption = "", vector = false, opener, close }: {
    src: string; alt?: string; caption?: string;
    /** Drawn from shapes, so it is sharp at any size. */ vector?: boolean;
    opener?: HTMLElement | null; close: () => void;
  } = $props();
  let dialog: HTMLDialogElement;
  let width = $state(0), height = $state(0);
  let natural = $state.raw<Box>();
  let gone = false;
  let failed = $state(false);
  const zoom = new Zoomer({ natural: () => natural, shown: stage => opening(natural, stage, vector), alone: true, outside: () => close() });
  const base = $derived(opening(natural, { width, height }, vector));

  // A native dialog is always in front, whatever the picture was opened from.
  $effect(() => {
    dialog.showModal?.();
    const off = untrack(() => openLayer({ close: () => close(), opener, covers: true }));
    // Closing it gives the keyboard back to what it was opened from.
    return () => { gone = true; off(); dialog.close?.(); };
  });
  $effect(() => { void width; void height; untrack(() => zoom.pan(0, 0)); });
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog bind:this={dialog} class="lightbox" aria-label={caption || alt || "Picture"} oncancel={e => { e.preventDefault(); close(); }} onclose={() => { if (!gone) close(); }}
  onkeydown={e => zoom.key(e)}>
  <div class="stage" class:zoomed={zoom.zoomed} class:dragging={zoom.dragging} bind:clientWidth={width} bind:clientHeight={height} {@attach zoom.stage}>
    {#if failed}<p role="alert">This picture is missing or can't be shown.</p>
    {:else}
      <img {src} {alt} class:vector draggable="false" style:visibility={natural ? "visible" : "hidden"}
        style:width="{base.width * zoom.z.scale}px" style:height="{base.height * zoom.z.scale}px"
        style:transform="translate(-50%, -50%) translate({zoom.z.x}px, {zoom.z.y}px)"
        onload={e => { const i = e.currentTarget as HTMLImageElement; natural = { width: i.naturalWidth, height: i.naturalHeight }; }}
        onerror={() => (failed = true)} />
    {/if}
  </div>
  <div class="bar">
    {#if caption}<span class="cap" title={caption}>{caption}</span>{/if}
    <ZoomControls {zoom} disabled={!natural} />
  </div>
  <button class="close" onclick={() => close()} aria-label="Close">×</button>
</dialog>

<style>
  dialog { position: fixed; inset: 0; width: 100%; height: 100%; max-width: none; max-height: none; margin: 0; padding: 0; border: 0; background: rgb(12 12 14 / .94); color: #eee; overflow: hidden; outline: none; }
  dialog[open] { display: grid; grid-template-rows: minmax(0, 1fr) auto; }
  .stage { position: relative; overflow: hidden; touch-action: none; user-select: none; }
  /* The viewer sits inside whatever opened it, so a thumbnail rule there must not limit it. */
  img { position: absolute; left: 50%; top: 50%; max-width: none !important; max-height: none !important; cursor: zoom-in; }
  .zoomed img { cursor: grab; }
  .dragging img { cursor: grabbing; }
  .vector { background: repeating-conic-gradient(#ddd 0 25%, #fff 0 50%) 0 0 / 16px 16px; }
  p { height: 100%; margin: 0; display: grid; place-items: center; }
  .bar { display: flex; align-items: center; justify-content: center; gap: 8px 18px; flex-wrap: wrap; padding: 10px 16px max(10px, env(safe-area-inset-bottom)); font-size: 14px; }
  .cap { min-width: 0; max-width: 900px; max-height: 4.5em; overflow: auto; }
  dialog :global(button) { color: #fff; background: #2c2c31; border-color: #4a4a52; }
  dialog .close { position: absolute; top: max(12px, env(safe-area-inset-top)); right: 16px; width: 40px; height: 40px; padding: 0; border-radius: 50%; font-size: 22px; line-height: 1; }
</style>
