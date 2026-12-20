<script lang="ts">
  // A shared image, video or 3D model: a thumbnail that opens full size (models open in the viewer).
  import { api, visualUrl } from "./api.svelte";
  import ChatImage from "./ChatImage.svelte";
  import { validImageId, type ImageScope } from "./chatImage";
  import ModelViewer from "./ModelViewer.svelte";

  let { id, caption = "", size = 160, mime = null, scope }: {
    id: string; caption?: string; size?: number; mime?: string | null; scope?: Exclude<ImageScope, { kind: "chat" }>;
  } = $props();
  let open = $state(false);
  let type = $state<string | null>(null);
  let failed = $state(false);
  let retry = $state(0);
  const project = $derived(scope?.projectId);
  const thread = $derived(scope?.kind === "item" ? scope.threadId : undefined);
  const identity = $derived(JSON.stringify([id, scope, mime, retry]));
  $effect(() => {
    identity;
    open = false;
    failed = false;
    type = null;
    if (!validImageId(id) || (mime != null && typeof mime !== "string")) { failed = true; return; }
    if (mime && (project === undefined || mime.startsWith("image/"))) { type = mime; return; }
    // Decisions and older shares lack MIME. Never guess on a failed lookup,
    // or route an image through the gallery based on stale media metadata.
    let active = true;
    api.visualGet(id).then(v => {
      if (!active) return;
      if (v.id !== id || !v.mime || (project !== undefined && v.project_id !== project) ||
          (thread !== undefined && v.thread_id !== thread)) failed = true;
      else type = v.mime;
    }).catch(() => { if (active) failed = true; });
    return () => { active = false; };
  });
  const kind = $derived(type?.startsWith("video/") ? "video" : type?.startsWith("model/") ? "model" : "image");
  // WebKitGTK won't play media straight from a custom scheme, so videos play from a blob in memory.
  let videoUrl = $state<string | null>(null);
  let videoErr = $state<string | null>(null);
  $effect(() => {
    if (!open || kind !== "video") return;
    let url: string | null = null;
    let cancelled = false;
    videoErr = null;
    fetch(visualUrl(id))
      .then((r) => r.blob())
      .then((b) => {
        if (cancelled) return;
        url = URL.createObjectURL(b);
        videoUrl = url;
      })
      .catch((e) => { if (!cancelled) videoErr = String(e); });
    return () => {
      cancelled = true;
      if (url) URL.revokeObjectURL(url);
      videoUrl = null;
    };
  });
</script>

{#if failed}
  <span class="small muted" role="status">Media unavailable. <button class="ghost small" onclick={() => retry++}>Retry media</button></span>
{:else if scope && type && kind === "image"}
  {#key identity}<ChatImage {id} {scope} {caption} {size} />{/key}
{:else}
<button class="thumb" style="--s: {size}px" disabled={!type} onclick={() => (open = true)} title={caption || "Open full size"}>
  {#if !type}
    <span class="ph"></span>
  {:else if kind === "video"}
    <span class="ph video">▶</span>
    <span class="badge">Video{type === "video/webm" ? "" : type === "video/quicktime" ? " · MOV" : " · MP4"}</span>
  {:else if kind === "model"}
    <span class="ph model">⬡</span>
    <span class="badge">3D {type === "model/fbx" ? "FBX" : "GLB"}</span>
  {:else}
    <img src={visualUrl(id)} alt={caption || "Shared image"} loading="lazy" />
  {/if}
</button>
{#if open}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="lightbox" onclick={(e) => e.target === e.currentTarget && (open = false)}>
    <button class="close" onclick={() => (open = false)} aria-label="Close">×</button>
    {#if kind === "video"}
      {#if videoUrl}
        <!-- svelte-ignore a11y_media_has_caption -->
        <video src={videoUrl} controls autoplay playsinline onerror={() => (videoErr = type === "video/webm" ? "This video couldn't be played." : "This MP4/MOV can't be played here yet: the H.264 decoder isn't installed (in the distrobox: sudo apt install gstreamer1.0-libav). WebM plays as is.")}></video>
      {:else if !videoErr}<div class="cap">Loading video…</div>{/if}
      {#if videoErr}<div class="cap">{videoErr}</div>{/if}
    {:else if kind === "model"}
      <div class="model-box"><ModelViewer url={visualUrl(id)} mime={type ?? "model/gltf-binary"} /></div>
    {:else}
      <img src={visualUrl(id)} alt={caption || "Shared image"} />
    {/if}
    {#if caption}<div class="cap">{caption}</div>{/if}
  </div>
{/if}
{/if}
<svelte:window onkeydown={(e) => open && e.key === "Escape" && (open = false)} />

<style>
  .thumb { position: relative; padding: 0; border-radius: 6px; overflow: hidden; width: var(--s); height: calc(var(--s) * 0.66); background: var(--hover); flex: none; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; display: block; pointer-events: none; }
  .ph { display: flex; width: 100%; height: 100%; align-items: center; justify-content: center; }
  .ph.video { font-size: calc(var(--s) * 0.22); color: #fff; background: #1d1e21; }
  .ph.model { font-size: calc(var(--s) * 0.3); color: var(--muted, #888); background: #2a2b2e; }
  .badge { position: absolute; left: 6px; bottom: 6px; background: rgb(0 0 0 / 0.65); color: #fff; font-size: 11px; border-radius: 4px; padding: 1px 6px; }
  .lightbox { position: fixed; inset: 0; z-index: 100; background: rgb(0 0 0 / 0.88); display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; padding: 24px; }
  .lightbox img, .lightbox video { max-width: 100%; max-height: calc(100% - 60px); object-fit: contain; }
  .model-box { width: min(1200px, 100%); height: calc(100% - 60px); }
  .close { position: absolute; top: 12px; right: 16px; font-size: 22px; background: none; border: none; color: #fff; }
  .cap { color: #eee; font-size: 14px; max-width: 900px; text-align: center; }
</style>
