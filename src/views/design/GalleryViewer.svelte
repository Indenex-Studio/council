<script lang="ts" module>
  export type Mode = "one" | "side" | "slide";
</script>
<script lang="ts">
  // One picture or video, alone or against another one. Both sides always share the same zoom and position.
  import { untrack } from "svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import Transport from "../../lib/ui131/studio/Transport.svelte";
  import { FRAME_GUESS, frameLength, ROLES, shortHash, stepFrame } from "../../lib/design/gallery";
  import { contain } from "../../lib/zoom";
  import { Zoomer } from "../../lib/zoomer.svelte";
  import ImageViewer from "../../lib/ImageViewer.svelte";
  import ZoomControls from "../../lib/ZoomControls.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { Media } from "../../lib/design/types";

  let { studio, media, other, mode, flipped = false, time = $bindable(0), shown = $bindable(false), marks = [], marked = null, onmark, onstep }: {
    studio: Studio; media: Media; other?: Media; mode: Mode;
    /** The open picture is the earlier one, so it goes to the left. */ flipped?: boolean;
    /** Seconds into the video. */ time?: number;
    /** The picture could be read, so a person can judge it. */ shown?: boolean;
    marks?: { id: string; time: number | null }[]; marked?: string | null; onmark?: (id: string) => void; onstep?: (by: 1 | -1) => void;
  } = $props();

  const pair = $derived(mode !== "one" && other ? other : undefined);
  const sliding = $derived(mode === "slide" && pair?.kind === media.kind);
  let stage = $state<HTMLElement>();
  let split = $state(50);
  let element = $state.raw<HTMLImageElement | HTMLVideoElement>();
  let second = $state.raw<HTMLImageElement | HTMLVideoElement>();
  const asVideo = (e: unknown) => typeof HTMLVideoElement !== "undefined" && e instanceof HTMLVideoElement ? e : undefined;
  const video = $derived(asVideo(element)), twin = $derived(asVideo(second));
  $effect(() => { shown = !!element; });

  // ---- zoom and position
  const panes = $derived(pair && !sliding ? 2 : 1);
  const own = (e: typeof element) => !e ? undefined : asVideo(e) ? { width: (e as HTMLVideoElement).videoWidth, height: (e as HTMLVideoElement).videoHeight }
    : { width: (e as HTMLImageElement).naturalWidth, height: (e as HTMLImageElement).naturalHeight };
  const zoom = new Zoomer({
    natural: () => own(element),
    // Two pictures move together, so each side may reach as far as the larger one.
    shown: box => {
      const a = contain(own(element), box), b = pair ? contain(own(second), box) : a;
      return { width: Math.max(a.width, b.width), height: Math.max(a.height, b.height) };
    },
    pane: at => at?.closest(".half")?.querySelector(".layer") ?? stage?.querySelector(".layer"),
  });
  $effect(() => { void panes; zoom.reset(); });
  let whole = $state(false);
  let opener = $state<HTMLButtonElement>();

  function key(e: KeyboardEvent) {
    if (e.target !== stage || e.ctrlKey || e.metaKey || e.altKey) return;
    if (zoom.key(e)) return;
    if ((e.key === "ArrowLeft" || e.key === "ArrowRight") && onstep) onstep(e.key === "ArrowRight" ? 1 : -1);
    else if (video && e.key === " ") toggle();
    else if (video && (e.key === "." || e.key === ",")) frame(e.key === "." ? 1 : -1);
    else return;
    e.preventDefault();
  }

  // ---- the line between before and after
  let sliderDrag = false;
  function slide(e: PointerEvent) {
    const r = stage?.querySelector(".half")?.getBoundingClientRect();
    if (sliderDrag && r?.width) split = Math.round(Math.max(0, Math.min(100, 100 * (e.clientX - r.left) / r.width)));
  }

  // ---- video
  let duration = $state(0), playing = $state(false), muted = $state(true), loop = $state(true);
  let measured = $state<number>();
  let frameStart: number | undefined;
  const frameTime = $derived(measured ?? FRAME_GUESS);
  $effect(() => {
    const v = video;
    if (!v) return;
    return untrack(() => {
      let alive = true;
      const times: number[] = [];
      frameStart = undefined;
      const sync = () => {
        if (!alive) return;
        time = v.paused && frameStart !== undefined && Math.abs(v.currentTime - frameStart) <= frameTime ? frameStart : v.currentTime;
        duration = v.duration;
        playing = !v.paused;
        const t = twin;
        if (t && t.readyState && Math.abs(t.currentTime - Math.min(v.currentTime, t.duration || 0)) > (v.paused ? 0.005 : 0.12)) t.currentTime = Math.min(v.currentTime, t.duration || 0);
      };
      const events = ["loadedmetadata", "durationchange", "timeupdate", "seeked", "play", "pause", "ended"];
      events.forEach(n => v.addEventListener(n, sync));
      const watch = () => v.requestVideoFrameCallback?.((_, info) => {
        if (!alive) return;
        if (!v.paused && times.length < 40) { times.push(info.mediaTime); measured = frameLength(times) ?? measured; }
        time = frameStart = info.mediaTime;
        watch();
      });
      watch();
      sync();
      return () => { alive = false; events.forEach(n => v.removeEventListener(n, sync)); v.pause(); };
    });
  });
  $effect(() => { if (video) { video.loop = loop; video.muted = muted; } if (twin) twin.muted = true; });
  $effect(() => { if (!twin) return; if (playing) void twin.play().catch(() => {}); else twin.pause(); });
  const toggle = () => { if (video) { if (video.paused) void video.play().catch(() => {}); else video.pause(); } };
  export function seek(to: number) { if (video) { video.pause(); video.currentTime = to; time = to; } }
  const frame = (by: 1 | -1) => { if (video) seek(stepFrame(video.currentTime, frameStart, by, frameTime, duration || Infinity)); };

  const caption = (m: Media) => `${m.title} · ${ROLES[m.role]} · ${shortHash(m.sha256)}`;
</script>

<div class="picture-viewer">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div class="stage" class:two={panes === 2} class:zoomed={zoom.zoomed} class:dragging={zoom.dragging} bind:this={stage} {@attach zoom.stage} tabindex="0" role="group"
    aria-label="{media.title}. Plus and minus zoom, arrow keys move." onkeydown={key}>
    {#if pair && !sliding}
      <figure class="half" class:last={flipped}><div class="layer"><div class="move" style:transform={zoom.transform}><Picture {studio} media={pair} fit="contain" controls={media.kind === "image"} bind:element={second} /></div></div><figcaption>{caption(pair)}</figcaption></figure>
      <figure class="half"><div class="layer"><div class="move" style:transform={zoom.transform}><Picture {studio} {media} fit="contain" bind:element /></div></div><figcaption>{caption(media)}</figcaption></figure>
    {:else}
      <div class="half">
        <div class="layer"><div class="move" style:transform={zoom.transform}><Picture {studio} {media} fit="contain" bind:element /></div></div>
        {#if pair}
          <div class="layer" style:clip-path={flipped ? `inset(0 0 0 ${split}%)` : `inset(0 ${100 - split}% 0 0)`}><div class="move" style:transform={zoom.transform}><Picture {studio} media={pair} fit="contain" bind:element={second} /></div></div>
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div class="line" data-drags style:left="{split}%" onpointerdown={e => { sliderDrag = true; e.currentTarget.setPointerCapture(e.pointerId); e.stopPropagation(); e.preventDefault(); }}
            onpointermove={slide} onpointerup={() => (sliderDrag = false)} onpointercancel={() => (sliderDrag = false)}><span aria-hidden="true">↔</span></div>
          <span class="tag left">Before</span><span class="tag right">After</span>
        {/if}
      </div>
    {/if}
  </div>

  {#if sliding && pair}
    <label class="slider"><span>Before<small>{(flipped ? media : pair).title}</small></span>
      <input type="range" min="0" max="100" bind:value={split} aria-label="Line between before and after" aria-valuetext="{split} percent shows the version before" />
      <span>After<small>{(flipped ? pair : media).title}</small></span></label>
  {/if}

  <div class="tools">
    <ZoomControls {zoom} />
    {#if media.kind === "image" && !pair}<button bind:this={opener} disabled={!element} onclick={() => (whole = true)}>Full size</button>{/if}
    <span class="muted hint">Click or scroll to zoom. Drag to move.</span>
  </div>

  {#if whole && element}<ImageViewer src={(element as HTMLImageElement).src} alt={media.title} caption={media.title} {opener} close={() => (whole = false)} />{/if}

  {#if media.kind === "video"}
    <Transport {time} {duration} {playing} {muted} notes={marks} selected={marked} disabled={!video} onplay={toggle}
      onmute={() => (muted = !muted)} onseek={t => { if (video) { video.currentTime = t; time = t; } }} onselect={id => onmark?.(id)}>
      {#snippet actions()}
        <span class="frames">
          <button disabled={!video} title="Back one frame (,)" onclick={() => frame(-1)}>Frame back</button>
          <button disabled={!video} title="Forward one frame (.)" onclick={() => frame(1)}>Frame forward</button>
          <button aria-pressed={loop} onclick={() => (loop = !loop)}>Repeat</button>
        </span>
      {/snippet}
    </Transport>
    <p class="muted rate">{measured ? `One frame lasts about ${Math.round(measured * 1000)} ms in this video.` : "The frame rate isn't known until the video has played. Until then a frame counts as 33 ms."}</p>
  {/if}
</div>

<style>
  .stage { width: 100%; aspect-ratio: 3 / 2; max-height: 66vh; min-height: 240px; border-radius: 14px; border: 1px solid var(--border); background: var(--code-bg); overflow: hidden; display: grid; gap: 1px; cursor: zoom-in; touch-action: pan-y; user-select: none; }
  .stage.zoomed { cursor: grab; touch-action: none; }
  .stage.dragging { cursor: grabbing; }
  .stage:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
  .last { order: 1; }
  .two { aspect-ratio: 2 / 1; grid-template-columns: 1fr 1fr; background: var(--border); }
  .half { position: relative; min-width: 0; min-height: 0; margin: 0; display: grid; grid-template-rows: minmax(0, 1fr) auto; overflow: hidden; background: var(--code-bg); }
  .half > .layer { grid-area: 1 / 1; min-height: 0; overflow: hidden; position: relative; }
  .move { position: absolute; inset: 0; }
  figcaption { padding: 8px 12px; font-size: 13px; color: var(--muted); background: var(--surface); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; position: relative; }
  .line { position: absolute; top: 0; bottom: 0; width: 36px; margin-left: -18px; cursor: ew-resize; touch-action: none; display: grid; place-items: center; }
  .line::before { content: ""; position: absolute; top: 0; bottom: 0; left: 17px; width: 2px; background: var(--accent); }
  .line span { position: relative; width: 34px; height: 34px; border-radius: 50%; display: grid; place-items: center; background: var(--accent); color: var(--accent-text); }
  .tag { position: absolute; top: 12px; padding: 3px 10px; border-radius: 9px; font-size: 13px; background: var(--surface); color: var(--text); pointer-events: none; }
  .left { left: 12px; } .right { right: 12px; }
  .slider { display: grid; grid-template-columns: minmax(0, 1fr) minmax(90px, 2fr) minmax(0, 1fr); gap: 14px; align-items: center; margin-top: 12px; font-size: 14px; }
  .slider span:last-child { text-align: right; }
  .slider small { display: block; font-size: 12.5px; color: var(--muted); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .slider input { width: 100%; accent-color: var(--accent); }
  .tools { display: flex; align-items: center; gap: 8px; margin-top: 12px; flex-wrap: wrap; }
  .tools button { min-height: 34px; min-width: 36px; }
  .hint { font-size: 13px; margin-left: auto; }
  .frames { display: flex; gap: 6px; flex-wrap: wrap; }
  .frames button { min-height: 34px; }
  .frames [aria-pressed="true"] { background: var(--selected); }
  .rate { font-size: 13px; margin: 8px 0 0; }
  @container (max-width: 640px) {
    .two { aspect-ratio: auto; max-height: none; grid-template-columns: 1fr; }
    .two .half { height: 260px; }
    .hint { display: none; }
  }
</style>
