<script lang="ts">
  // Everything in the game as one connected reference: an index, and a page for each record.
  import type { Project } from "../../lib/api.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import EncyclopediaIndex from "./EncyclopediaIndex.svelte";
  import EncyclopediaItem from "./EncyclopediaItem.svelte";
  let { studio }: { studio: Studio; project: Project } = $props();
  const subject = $derived(studio.place.subject);
  const record = $derived(studio.record(subject));
</script>

{#if !studio.snapshot?.records.length}
  <h2>Encyclopedia</h2>
  <p class="muted">These design files hold no items, recipes or creatures yet. Import a folder with a records file to browse them here.</p>
{:else if subject && !record}
  <h2>Not in this version</h2>
  <p class="muted">The open version of the design files has no record “{subject}”. It may have been renamed or removed.</p>
  <button onclick={() => studio.go({ tab: "encyclopedia" })}>Show all records</button>
{:else if record}
  {#key record.id}<EncyclopediaItem {studio} {record} />{/key}
{:else}
  <EncyclopediaIndex {studio} />
{/if}

<style>
  h2 { font-size: 24px; margin: 0 0 8px; }
  p { font-size: 15px; max-width: 60ch; line-height: 1.6; }
</style>
