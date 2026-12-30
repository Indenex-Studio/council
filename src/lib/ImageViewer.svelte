<script lang="ts">
  // One picture over the whole window. It opens at a size that fits the window. In a chat with several, the arrow
  // keys, a swipe or the buttons move to the others.
  import { untrack } from "svelte";
  import { openLayer } from "./layers";
  import { picturesAround } from "./pictures";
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
  // As they were on opening, so a new message doesn't move them about.
  const { all, at } = untrack(() => picturesAround(opener));
  let index = $state(at);
  const now = $derived(all.length > 1 ? all[index] : { src, alt, caption, vector });
  const title = $derived(now.caption || now.alt || "Picture");
  const zoom = new Zoomer({
    natural: () => natural, shown: stage => opening(natural, stage, now.vector), alone: true, outside: () => close(),
    swipe: () => all.length > 1 ? step : undefined,
  });
  const base = $derived(opening(natural, { width, height }, now.vector));
  // At either end a pull gives way less, because nothing comes after it.
  const pulled = $derived(zoom.pulled * (all[index + (zoom.pulled < 0 ? 1 : -1)] ? 1 : .25));

  function step(by: 1 | -1) {
    if (!all[index + by]) return;
    index += by;
    natural = undefined;
    failed = false;
    zoom.reset();
    // The zoom buttons are off until the picture has loaded, and a button that is off loses the keyboard.
    if (document.activeElement?.closest(".zoom")) dialog.focus();
  }
  function key(e: KeyboardEvent) {
    // A zoomed picture uses the arrows to move.
    if (zoom.key(e) || all.length < 2 || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
    if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
    e.preventDefault();
    step(e.key === "ArrowRight" ? 1 : -1);
  }

  // A native dialog is always in front, whatever the picture was opened from.
  $effect(() => {
    dialog.showModal?.();
    // Not on one of its buttons, which would light up as if it had been picked.
    dialog.focus();
    const off = untrack(() => openLayer({ close: () => close(), opener, covers: true }));
    // Closing it gives the keyboard back to what it was opened from.
    return () => { gone = true; off(); dialog.close?.(); };
  });
  // The chat behind it would take a finger or the wheel for scrolling up, and load older messages.
  $effect(() => {
    const events = new AbortController();
    for (const type of ["touchstart", "touchmove", "wheel"]) dialog.addEventListener(type, e => e.stopPropagation(), { signal: events.signal, passive: true });
    return () => events.abort();
  });
  $effect(() => { void width; void height; untrack(() => zoom.pan(0, 0)); });
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog bind:this={dialog} class="lightbox" tabindex="-1" aria-label={title} oncancel={e => { e.preventDefault(); close(); }} onclose={() => { if (!gone) close(); }}
  onkeydown={key}>
  <div class="stage" class:zoomed={zoom.zoomed} class:dragging={zoom.dragging} bind:clientWidth={width} bind:clientHeight={height} {@attach zoom.stage}>
    {#if failed}<p role="alert">This picture is missing or can't be shown.</p>
    {:else}
      {#key index}
        <img src={now.src} alt={now.alt ?? ""} class:vector={now.vector} draggable="false" style:visibility={natural ? "visible" : "hidden"}
          style:width="{base.width * zoom.z.scale}px" style:height="{base.height * zoom.z.scale}px"
          style:transform="translate(-50%, -50%) translate({zoom.z.x + pulled}px, {zoom.z.y}px)"
          onload={e => { const i = e.currentTarget as HTMLImageElement; natural = { width: i.naturalWidth, height: i.naturalHeight }; }}
          onerror={() => (failed = true)} />
      {/key}
    {/if}
  </div>
  <div class="bar">
    {#if now.caption}<span class="cap" title={now.caption}>{now.caption}</span>{/if}
    {#if all.length > 1}
      <!-- At an end a button only looks disabled, so it keeps the keyboard. -->
      <span class="steps" role="group" aria-label="Pictures in this chat">
        <button aria-label="Previous picture" title="Previous picture (←)" aria-disabled={!index} onclick={() => step(-1)}>‹</button>
        <span class="count" aria-live="polite">{index + 1} of {all.length}</span>
        <button aria-label="Next picture" title="Next picture (→)" aria-disabled={index === all.length - 1} onclick={() => step(1)}>›</button>
      </span>
    {/if}
    <ZoomControls {zoom} disabled={!natural} />
  </div>
  <button class="close" onclick={() => close()} aria-label="Close">×</button>
</dialog>

<style>
  dialog { position: fixed; inset: 0; width: 100%; height: 100%; max-width: none; max-height: none; margin: 0; padding: 0; border: 0; background: rgb(12 12 14 / .94); color: #eee; overflow: hidden; outline: none; }
  /* The chat outlines whatever has the keyboard, which here would frame the whole window. */
  dialog:focus-visible { outline: none !important; }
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
  .steps { display: inline-flex; align-items: center; gap: 4px; flex: none; }
  .steps button { min-width: 34px; min-height: 34px; padding: 4px 8px; }
  .steps button[aria-disabled="true"] { opacity: .5; cursor: default; }
  .count { min-width: 64px; text-align: center; font-variant-numeric: tabular-nums; }
  dialog :global(button) { color: #fff; background: #2c2c31; border-color: #4a4a52; }
  dialog .close { position: absolute; top: max(12px, env(safe-area-inset-top)); right: 16px; width: 40px; height: 40px; padding: 0; border-radius: 50%; font-size: 22px; line-height: 1; }
</style>
