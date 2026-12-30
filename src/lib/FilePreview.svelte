<script lang="ts">
  import { api, isRemote } from "./api.svelte";
  import { openFile } from "./openOutside";
  import Markdown from "./Markdown.svelte";
  import ZoomImage from "./ZoomImage.svelte";
  import CodeView from "./CodeView.svelte";

  let { projectId, name }: { projectId: string; name: string } = $props();
  let f = $state<{ kind: string; content: string; truncated: boolean } | null>(null);
  let err = $state<string | null>(null);

  $effect(() => {
    f = null;
    err = null;
    api.fileRead(projectId, name).then((x) => (f = x)).catch((e) => (err = String(e)));
  });
  const lang = $derived(name.split(".").pop()?.toLowerCase() ?? null);
</script>

<div class="fp">
  <div class="row"><strong class="grow">{name}</strong>{#if !isRemote}<button class="ghost small" onclick={() => openFile(projectId, name)}>Open</button>{/if}</div>
  {#if err}<div class="error-box small">{err}</div>{/if}
  {#if f}
    {#if f.kind === "image"}
      <ZoomImage src={f.content} alt={name} vector={/\.svg$/i.test(name)} />
    {:else if f.kind === "pdf"}
      <p class="small muted">PDF preview isn't shown inside Council. Use Open to view it in your PDF viewer.</p>
    {:else if f.kind === "markdown"}
      <Markdown text={f.content} />
    {:else if f.kind === "text"}
      <CodeView code={f.content} {lang} />
    {:else}
      <p class="small muted">No preview for this kind of file.</p>
    {/if}
    {#if f.truncated}<p class="small muted">Showing the first 1 MB.</p>{/if}
  {/if}
</div>

<style>
  .fp { display: flex; flex-direction: column; gap: 8px; }
  .fp :global(.zoomable) { align-self: flex-start; }
  .fp :global(.zoomable img) { border-radius: 6px; }
</style>
