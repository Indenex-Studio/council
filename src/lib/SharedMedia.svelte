<script lang="ts">
  // Shared media in a chat or on a card. An "after" shows its "before" beside it and opens the two in the
  // comparison view.
  import { api, type Visual } from "./api.svelte";
  import { app } from "./state.svelte";
  import VisualThumb from "./VisualThumb.svelte";

  // `before` is what the timeline item recorded: null means it has none, undefined that nobody knows yet.
  let { id, before, mime = null, caption = "", size = 320 }: {
    id: string; before?: string | null; mime?: string | null; caption?: string; size?: number;
  } = $props();
  let media = $state.raw<Visual | null>(null);
  // The pair as it is now: either one may have been removed since.
  $effect(() => {
    media = null;
    if (before === null) return;
    let active = true;
    api.visualGet(id).then(v => { if (active) media = v; }).catch(() => {});
    return () => { active = false; };
  });
  const pair = $derived(media?.id === id && media.before_id ? { before: media.before_id, project: media.project_id } : null);
</script>

{#if pair}
  <div class="pair">
    <figure><figcaption class="small muted">Before</figcaption><VisualThumb id={pair.before} mime={media!.mime} caption={"Before: " + caption} size={size * .75} /></figure>
    <figure><figcaption class="small muted">After</figcaption><VisualThumb {id} mime={media!.mime} {caption} size={size * .75} /></figure>
  </div>
  <button class="compare" onclick={() => (app.view = { kind: "project", id: pair.project, section: "visuals", visual: id })}>Compare before and after</button>
{:else}
  <VisualThumb {id} mime={mime ?? media?.mime ?? null} {caption} {size} />
{/if}

<style>
  .pair { display: flex; flex-wrap: wrap; gap: 8px; max-width: 100%; }
  figure { margin: 0; min-width: 0; max-width: 100%; }
  figcaption { margin-bottom: 3px; }
  .compare { align-self: flex-start; }
</style>
