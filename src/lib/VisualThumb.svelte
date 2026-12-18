<script lang="ts">
  // A shared image: a thumbnail that opens full size.
  import { visualUrl } from "./api";

  let { id, caption = "", size = 160 }: { id: string; caption?: string; size?: number } = $props();
  let open = $state(false);
</script>

<button class="thumb" style="--s: {size}px" onclick={() => (open = true)} title={caption || "Open full size"}>
  <img src={visualUrl(id)} alt={caption || "Shared image"} loading="lazy" />
</button>
{#if open}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="lightbox" onclick={() => (open = false)}>
    <img src={visualUrl(id)} alt={caption || "Shared image"} />
    {#if caption}<div class="cap">{caption}</div>{/if}
  </div>
{/if}
<svelte:window onkeydown={(e) => open && e.key === "Escape" && (open = false)} />

<style>
  .thumb { padding: 0; border-radius: 6px; overflow: hidden; width: var(--s); height: calc(var(--s) * 0.66); background: var(--hover); flex: none; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; display: block; }
  .lightbox { position: fixed; inset: 0; z-index: 100; background: rgb(0 0 0 / 0.85); display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; padding: 24px; cursor: zoom-out; }
  .lightbox img { max-width: 100%; max-height: calc(100% - 60px); object-fit: contain; }
  .cap { color: #eee; font-size: 14px; max-width: 900px; text-align: center; }
</style>
