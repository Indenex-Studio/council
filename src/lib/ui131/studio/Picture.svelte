<script lang="ts">
  import { onMount } from "svelte";
  import { playerUrl, visualUrl, type Visual } from "../../api.svelte";
  import { videoProblem } from "../../videoProblem";
  import { kind, title } from "./media";
  import type { Size } from "./annotations";

  // The parent keys each instance by its complete revision.
  let { visual, muted = true, ready, failed, frame, onduration, ontime, onstop, onstill }:
    { visual: Visual; muted?: boolean; ready: (size: Size, video?: HTMLVideoElement) => void;
      failed: (message: string) => void; frame?: (at: number | null) => void;
      /** The length changed after ready. Streamed files report Infinity until they have played through. */
      onduration?: (seconds: number) => void;
      onstill?: () => void; ontime?: () => void; onstop?: () => void } = $props();

  let url = $state("");
  let video: HTMLVideoElement | undefined;
  let pending: number | undefined;
  let alive = true;
  let decoded = false;

  // A custom scheme can't stream to WebKitGTK. Fetch only the visible media and
  // release both the decoder and the blob when this revision leaves the stage.
  onMount(() => {
    const source = visualUrl(visual.id);
    if (kind(visual) === "image") {
      url = source;
      return;
    }
    const request = new AbortController();
    let objectUrl = "";
    void (async () => {
      try {
        const response = await fetch(source, { signal: request.signal, cache: "no-store", redirect: "error" });
        if (!response.ok) throw Error();
        const blob = await response.blob();
        if (request.signal.aborted) return;
        if (!blob.size || blob.type !== visual.mime) {
          failed("The file is empty or its type has changed.");
          return;
        }
        const address = await playerUrl(blob, "/" + visual.id);
        if (request.signal.aborted) return URL.revokeObjectURL(address);
        url = objectUrl = address;
      } catch {
        if (!request.signal.aborted) failed("The video is missing or could not be read.");
      }
    })();
    return () => {
      alive = false;
      request.abort();
      if (video) {
        if (pending !== undefined) video.cancelVideoFrameCallback(pending);
        video.pause();
        video.removeAttribute("src");
        video.load();
      }
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  });

  function track(v: HTMLVideoElement) {
    video = v;
    if (!frame || !alive || !v.requestVideoFrameCallback || pending !== undefined) return;
    pending = v.requestVideoFrameCallback((_, info) => {
      pending = undefined;
      if (!alive) return;
      frame?.(info.mediaTime);
      if (!v.paused) track(v);
    });
  }

  function loaded(v: HTMLVideoElement) {
    if (!alive) return;
    if (!v.videoWidth || !v.videoHeight || !(v.duration > 0)) {
      failed("This video has no readable duration or picture.");
      return;
    }
    video = v;
    decoded = true;
    ready({ width: v.videoWidth, height: v.videoHeight }, v);
    track(v);
  }
</script>

{#if url && kind(visual) === "image"}
  <img src={url} alt={title(visual)} draggable="false"
    onload={({ currentTarget }) => { const img = currentTarget as HTMLImageElement; ready({ width: img.naturalWidth, height: img.naturalHeight }); }}
    onerror={() => failed("The image is missing or could not be decoded.")} />
{:else if url}
  <!-- svelte-ignore a11y_media_has_caption -->
  <video src={url} playsinline {muted} aria-label={title(visual)}
    onloadedmetadata={e => video = e.currentTarget}
    onloadeddata={(e) => loaded(e.currentTarget)}
    ondurationchange={(e) => { if (alive && decoded) onduration?.(e.currentTarget.duration); }}
    onplay={(e) => track(e.currentTarget)}
    onseeking={e => { track(e.currentTarget); }}
    onseeked={() => { if (alive) { ontime?.(); onstill?.(); } }} ontimeupdate={() => alive && ontime?.()}
    onpause={() => { if (alive) { onstop?.(); onstill?.(); } }} onended={() => alive && onstop?.()}
    onerror={(e) => alive && failed(videoProblem(visual.mime, (e.currentTarget as HTMLVideoElement).error))}></video>
{/if}

<style>
  img, video { display: block; width: 100%; height: 100%; object-fit: contain; pointer-events: none; }
</style>
