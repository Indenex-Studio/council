<script lang="ts">
  // A shared image, video or 3D model: a thumbnail that opens full size (models open in the viewer).
  import { api, playerUrl, previewUrl, visualUrl } from "./api.svelte";
  import { videoProblem } from "./videoProblem";
  import ImageViewer from "./ImageViewer.svelte";
  import ModelViewer from "./ModelViewer.svelte";
  import { picture } from "./pictures";
  import { openLayer } from "./layers";

  let { id, caption = "", size = 160, mime = null, onopen }: { id: string; caption?: string; size?: number; mime?: string | null; onopen?: () => void } = $props();
  /** Wider than this a small copy would look soft on a screen with two pixels for one (`COVER` in previews.rs). */
  const PREVIEW_WIDTH = 280;
  let open = $state(false);
  let thumb = $state<HTMLButtonElement>();
  $effect(() => {
    if (open && kind !== "image") return openLayer({ close: () => (open = false), opener: thumb, covers: true });
  });
  let type = $state<string | null>(null);
  $effect(() => {
    type = mime;
    if (!mime) api.visualGet(id).then((v) => (type = v.mime)).catch(() => (type = "image/png"));
  });
  const kind = $derived(type?.startsWith("video/") ? "video" : type?.startsWith("model/") ? "model" : "image");
  const shown = $derived({ src: visualUrl(id), alt: caption || "Shared image", caption });
  // WebKitGTK won't play media straight from a custom scheme: playerUrl gives an address that it plays.
  let player = $state<HTMLVideoElement>();
  let videoUrl = $state<string | null>(null);
  let videoErr = $state<string | null>(null);
  $effect(() => {
    if (!open || kind !== "video") return;
    let url: string | null = null;
    let cancelled = false;
    videoErr = null;
    const controller = new AbortController();
    document.addEventListener("visibilitychange", () => {
      if (document.hidden) player?.pause();
    }, { signal: controller.signal });
    fetch(visualUrl(id), { signal: controller.signal })
      .then((r) => { if (!r.ok) throw Error("Video unavailable"); return r.blob(); })
      .then((b) => playerUrl(b, "/" + id))
      .then((u) => {
        if (cancelled) return URL.revokeObjectURL(u);
        url = videoUrl = u;
      })
      .catch((e) => { if (!cancelled) videoErr = String(e); });
    return () => {
      cancelled = true;
      controller.abort();
      player?.pause();
      if (url) URL.revokeObjectURL(url);
      videoUrl = null;
    };
  });
</script>

<button bind:this={thumb} {@attach picture(() => type && kind === "image" ? shown : undefined)} class="thumb" style="--s: {size}px" onclick={() => onopen ? onopen() : (open = true)} aria-label={caption || "Open full size"} title={caption || "Open full size"}>
  {#if !type}
    <span class="ph"></span>
  {:else if kind === "video"}
    <span class="ph video">▶</span>
    <span class="badge">Video{type === "video/webm" ? "" : type === "video/quicktime" ? " · MOV" : " · MP4"}</span>
  {:else if kind === "model"}
    <span class="ph model">⬡</span>
    <span class="badge">3D {type === "model/fbx" ? "FBX" : "GLB"}</span>
  {:else}
    <img src={size > PREVIEW_WIDTH ? visualUrl(id) : previewUrl(id)} alt={caption || "Shared image"} loading="lazy" />
  {/if}
</button>
{#if open && kind === "image"}
  <ImageViewer {...shown} opener={thumb} close={() => (open = false)} />
{:else if open}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="lightbox" onclick={(e) => e.target === e.currentTarget && (open = false)}>
    <button class="close" onclick={() => (open = false)} aria-label="Close">×</button>
    {#if kind === "video"}
      {#if videoUrl}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video bind:this={player} src={videoUrl} controls playsinline onerror={(e) => (videoErr = videoProblem(type, (e.currentTarget as HTMLVideoElement).error))}></video>
      {:else if !videoErr}<div class="cap">Loading video…</div>{/if}
      {#if videoErr}<div class="cap">{videoErr}</div>{/if}
    {:else}
      <div class="model-box"><ModelViewer url={visualUrl(id)} mime={type ?? "model/gltf-binary"} /></div>
    {/if}
    {#if caption}<div class="cap">{caption}</div>{/if}
  </div>
{/if}

<style>
  .thumb { position: relative; padding: 0; border-radius: 6px; overflow: hidden; width: var(--s); max-width: 100%; height: calc(var(--s) * 0.66); background: var(--hover); flex: none; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; display: block; pointer-events: none; }
  .ph { display: flex; width: 100%; height: 100%; align-items: center; justify-content: center; }
  .ph.video { font-size: calc(var(--s) * 0.22); color: #fff; background: #1d1e21; }
  .ph.model { font-size: calc(var(--s) * 0.3); color: var(--muted, #888); background: #2a2b2e; }
  .badge { position: absolute; left: 6px; bottom: 6px; background: rgb(0 0 0 / 0.65); color: #fff; font-size: 11px; border-radius: 4px; padding: 1px 6px; }
  .lightbox { position: fixed; inset: 0; z-index: 100; background: rgb(0 0 0 / 0.88); display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; padding: 24px; }
  .lightbox video { max-width: 100%; max-height: calc(100% - 60px); object-fit: contain; }
  .model-box { width: min(1200px, 100%); height: calc(100% - 60px); }
  .close { position: absolute; top: 12px; right: 16px; font-size: 22px; background: none; border: none; color: #fff; }
  .cap { color: #eee; font-size: 14px; max-width: 900px; text-align: center; }
</style>
