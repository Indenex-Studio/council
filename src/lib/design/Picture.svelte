<script lang="ts">
  // One stored picture or video. It is read only when it comes near the screen.
  import { untrack } from "svelte";
  import type { Media } from "./types";
  import type { Studio } from "./studio.svelte";
  import { mediaUrl, videoUrl } from "./media";

  let { studio, media, fit = "cover", controls = false, element = $bindable() }: {
    studio: Studio; media: Media; fit?: "cover" | "contain"; controls?: boolean;
    /** A picture only once it is on screen: nobody can judge or zoom one that is still loading. */
    element?: HTMLImageElement | HTMLVideoElement;
  } = $props();
  let box: HTMLDivElement;
  let near = $state(false);
  let url = $state<string | null>(null);
  let failed = $state(false), loaded = $state(false);
  /** Each reading gets an <img> of its own: one that is given the same address again never says that it loaded. */
  let reading = $state(0);

  $effect(() => {
    if (typeof IntersectionObserver === "undefined") { near = true; return; }
    const seen = new IntersectionObserver(entries => { if (entries.some(e => e.isIntersecting)) near = true; }, { rootMargin: "300px" });
    seen.observe(box);
    return () => seen.disconnect();
  });
  $effect(() => {
    const revision = studio.snapshot?.revision;
    if (!near || !revision) return;
    let current = true, mine: string | undefined;
    url = null;
    failed = loaded = false;
    untrack(() => reading++);
    if (media.kind === "video") videoUrl(studio.projectId, revision, media.path).then(u => { if (current) url = mine = u; else URL.revokeObjectURL(u); }, () => { if (current) failed = true; });
    else mediaUrl(studio.projectId, revision, media.path).then(u => { if (current) url = u; }, () => { if (current) failed = true; });
    return () => { current = false; if (media.kind !== "video") element = undefined; if (mine) URL.revokeObjectURL(mine); };
  });
</script>

<div class="picture" bind:this={box} style:--fit={fit}>
  {#if failed}<span class="muted small">This file is missing or can't be shown.</span>
  {:else if !url}<span class="muted small">Loading…</span>
  {:else if media.kind === "video"}<!-- svelte-ignore a11y_media_has_caption --><video bind:this={element} src={url} {controls} muted loop playsinline preload="metadata" aria-label={media.title} onerror={() => (failed = true)}></video>
  {:else}{#key reading}<img class:loaded src={url} alt={media.title} draggable="false" decoding="async" onload={e => { loaded = true; element = e.currentTarget as HTMLImageElement; }} onerror={() => { failed = true; element = undefined; }} />{/key}
    {#if !loaded}<span class="muted small" aria-hidden="true">Loading…</span>{/if}{/if}
</div>

<style>
  .picture { width: 100%; height: 100%; min-height: 60px; display: grid; place-items: center; overflow: hidden; background: var(--code-bg); border-radius: inherit; }
  .picture > * { grid-area: 1 / 1; }
  img:not(.loaded) { visibility: hidden; }
  img, video { width: 100%; height: 100%; object-fit: var(--fit); display: block; }
</style>
