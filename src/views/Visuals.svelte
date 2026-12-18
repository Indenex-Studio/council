<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  // A project's shared images: concept art, progress shots and finals, newest first.
  import { app } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { api, type Project, type Visual } from "../lib/api.svelte";
  import VisualThumb from "../lib/VisualThumb.svelte";

  let { project }: { project: Project } = $props();
  let list = $state<Visual[]>([]);
  let kind = $state<"" | Visual["kind"]>("");
  let thread = $state("");
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));

  $effect(() => {
    void projects.visualsTick;
    api.visualsList(project.id).then((v) => (list = v)).catch((e) => (err = String(e)));
  });
  const threads = $derived(projects.threads[project.id] ?? []);
  const threadName = (id: string | null) => {
    const t = threads.find((x) => x.id === id);
    return t ? `${t.number}: ${t.title}` : id ? "Coordinator" : "";
  };
  const shown = $derived(list.filter((v) => (!kind || v.kind === kind) && (!thread || v.thread_id === thread)));
  const label = { concept: "Concept", progress: "Progress", final: "Final" } as const;
  const statusText = { new: "", approved: "Approved", changes: "Changes asked" } as const;

  let picker: HTMLInputElement | undefined = $state();
  let addKind = $state<Visual["kind"]>("concept");
  let uploading = $state(false);
  async function upload(files: FileList | null) {
    if (!files?.length) return;
    uploading = true;
    err = null;
    try {
      for (const f of Array.from(files)) await api.visualUpload(project.id, f, addKind, f.name.replace(/\.[^.]+$/, ""));
      list = await api.visualsList(project.id);
    } catch (e) {
      err = String(e);
    } finally {
      uploading = false;
      if (picker) picker.value = "";
    }
  }

  async function remove(v: Visual) {
    if (!confirm("Remove this image from Council? (The original file isn't touched.)")) return;
    await api.visualDelete(v.id);
    list = list.filter((x) => x.id !== v.id);
  }
</script>

<div class="page wide">
  <div class="row top">
    <h1 class="grow">Visuals</h1>
    <select bind:value={kind} aria-label="Kind">
      <option value="">All kinds</option><option value="concept">Concept art</option><option value="progress">Progress</option><option value="final">Final</option>
    </select>
    <select bind:value={addKind} aria-label="Kind for added media" title="Added as">
      <option value="concept">as concept</option><option value="progress">as progress</option><option value="final">as final</option>
    </select>
    <button onclick={() => picker?.click()} disabled={uploading}>{uploading ? "Adding…" : "Add media"}</button>
    <input type="file" hidden multiple accept=".png,.jpg,.jpeg,.webp,.gif,.mp4,.mov,.webm,.glb,.fbx" bind:this={picker} onchange={(e) => upload(e.currentTarget.files)} />
    <select bind:value={thread} aria-label="Thread">
      <option value="">All threads</option>
      {#each threads as t (t.id)}<option value={t.id}>{t.number}: {t.title}</option>{/each}
    </select>
  </div>
  <p class="small muted">Images, videos and 3D models the workers and the coordinator share as graphical work goes: concept art first, progress along the way, and the final result. Click one to open it; models open in a viewer with their animations. Add your own references with Add media.</p>
  {#if err}<div class="error-box small">{err}</div>{/if}
  {#if !shown.length}
    <p class="muted">No images yet. Start graphical work with “Graphical work” ticked (or let the coordinator do it) and they'll appear here.</p>
  {/if}
  <div class="grid">
    {#each shown as v (v.id)}
      <div class="card tile" class:approved={v.status === "approved"} class:changes={v.status === "changes"}>
        <VisualThumb id={v.id} mime={v.mime} caption={v.caption} size={260} />
        <div class="row small"><span class="chip">{label[v.kind]}</span>{#if statusText[v.status]}<span class="chip st">{statusText[v.status]}</span>{/if}<span class="grow"></span><span class="muted">{new Date(v.created_at).toLocaleString()}</span></div>
        {#if v.caption}<div class="small cap">{v.caption}</div>{/if}
        {#if v.feedback}<div class="small muted">You said: {v.feedback}</div>{/if}
        <div class="row small">
          {#if v.thread_id && threads.some((t) => t.id === v.thread_id)}
            <button class="ghost link" onclick={() => (app.view = { kind: "thread", id: v.thread_id!, projectId: project.id })}>{threadName(v.thread_id)}</button>
          {:else}<span class="muted">{v.by_label}</span>{/if}
          <span class="grow"></span>
          <button class="ghost small" onclick={() => remove(v)} title="Remove from Council">Remove</button>
        </div>
      </div>
    {/each}
  </div>
</div>

<style>
  .top { gap: 8px; flex-wrap: wrap; padding-right: 36px; }
  .top h1 { min-width: 120px; margin: 0; }
  .top select { width: auto; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(276px, 1fr)); gap: 12px; margin-top: 12px; }
  .tile { display: flex; flex-direction: column; gap: 6px; padding: 8px; }
  .tile.approved { border-color: var(--ok, #2a9d55); }
  .tile.changes { border-color: var(--warn); }
  .chip { border: 1px solid var(--border); border-radius: 999px; padding: 0 7px; }
  .st { font-weight: 600; }
  .cap { white-space: pre-wrap; }
  .link { color: var(--accent); padding: 0; }
</style>
