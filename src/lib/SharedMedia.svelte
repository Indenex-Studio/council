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
  let problem = $state<"" | "failed" | "gone">("");
  let attempt = $state(0);
  // The pair as it is now: either one may have been removed since.
  $effect(() => {
    void attempt;
    media = null;
    problem = "";
    if (before === null) return;
    const recorded = before;
    let active = true;
    void (async () => {
      const [after, found] = await Promise.all([api.visualGet(id), recorded ? api.visualGet(recorded).catch(() => null) : null]);
      // The list tells a removed "before" from one that couldn't be read: an older Council leaves the link behind.
      const old = after.before_id;
      const here = !old || found?.id === old || (await api.visualsList(after.project_id)).some(v => v.id === old);
      if (!active) return;
      media = here ? after : { ...after, before_id: null };
      if (recorded && !media.before_id) problem = "gone";
    })().catch(() => { if (active && recorded) problem = "failed"; });
    return () => { active = false; };
  });
  // A recorded pair takes its room at once. Growing after a chat has opened would leave the chat above its end.
  const known = $derived(media?.id === id ? media : null);
  const old = $derived(known ? known.before_id : problem ? null : before);
</script>

{#if old}
  <div class="pair">
    <figure><figcaption class="small muted">Before</figcaption><VisualThumb id={old} mime={known?.mime ?? mime} caption={"Before: " + caption} size={size * .75} /></figure>
    <figure><figcaption class="small muted">After</figcaption><VisualThumb {id} mime={known?.mime ?? mime} {caption} size={size * .75} /></figure>
  </div>
  <button class="compare" disabled={!known} onclick={() => known && (app.view = { kind: "project", id: known.project_id, section: "visuals", visual: id })}>Compare before and after</button>
{:else}
  <VisualThumb {id} mime={mime ?? media?.mime ?? null} {caption} {size} />
  {#if problem}
    <div class="small muted" role="status">
      {problem === "gone" ? "The before image was removed from Council." : "The before image couldn't be loaded."}
      {#if problem === "failed"}<button class="small" onclick={() => attempt++}>Retry</button>{/if}
    </div>
  {/if}
{/if}

<style>
  .pair { display: flex; flex-wrap: wrap; gap: 8px; max-width: 100%; }
  figure { margin: 0; min-width: 0; max-width: 100%; }
  figcaption { margin-bottom: 3px; }
  .compare { align-self: flex-start; }
</style>
