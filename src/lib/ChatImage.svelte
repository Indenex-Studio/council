<script lang="ts">
  import { api } from "./api.svelte";
  import { mountImage, type ImageScope } from "./chatImage";

  let { id, scope, caption = "", size }: {
    id: string; scope: ImageScope; caption?: string; size?: number;
  } = $props();
  const alt = $derived(size ? caption || "Shared image" : "Pasted");
  let url = $state<string | null>();
  let open = $state(false);
  const load = (signal: AbortSignal) => api.chatImageRead(id, scope, signal);
  const settled = (result: string | null) => { url = result; };
  function show(viewer: HTMLDialogElement) { viewer.showModal(); }
</script>

{#if url === null}
  <span class="small muted" role="status">Image unavailable. <button class="ghost small" onclick={() => url = undefined}>Retry image</button></span>
{:else}
  <button class="picture" class:shared={!!size} style:--size={size ? size + "px" : undefined}
    disabled={!url} title={caption || "Open full size"} onclick={() => open = true}>
    <img {alt} use:mountImage={{ load, settled }} />
  </button>
  {#if open && url}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions -->
    <dialog use:show aria-label={alt} onclose={() => open = false} onclick={e => { if (e.target === e.currentTarget) open = false; }}>
      <button class="close" aria-label="Close" onclick={() => open = false}>×</button>
      <img src={url} {alt} onerror={() => { open = false; url = null; }} />
      {#if caption}<div>{caption}</div>{/if}
    </dialog>
  {/if}
{/if}

<style>
  .picture { padding: 0; max-width: 100%; border-radius: 6px; overflow: hidden; border: 1px solid var(--border); }
  .picture img { display: block; max-height: 220px; max-width: 100%; }
  .picture.shared { width: var(--size); height: calc(var(--size) * 0.66); background: var(--hover); border: none; }
  .shared img { width: 100%; height: 100%; object-fit: cover; }
  dialog { background: transparent; color: #eee; border: none; text-align: center; }
  dialog::backdrop { background: rgb(0 0 0 / 0.88); }
  dialog img { max-width: 90vw; max-height: 85vh; object-fit: contain; }
  .close { position: fixed; top: 12px; right: 16px; font-size: 22px; background: none; border: none; color: #fff; }
</style>
