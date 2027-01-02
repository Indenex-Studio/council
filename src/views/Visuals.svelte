<script lang="ts">
  import { ask } from "../lib/ask";
  import { autoClear } from "../lib/flash.svelte";
  // A project's shared images: concept art, progress shots and finals, newest first.
  import { app } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { api, onEvent, type Project, type Visual } from "../lib/api.svelte";
  import { onMount, untrack } from "svelte";
  import { annotations } from "../lib/ui131/studio/annotations";
  import { revision, short, type Revision } from "../lib/ui131/studio/media";
  import Studio from "../lib/ui131/studio/Studio.svelte";
  import VisualThumb from "../lib/VisualThumb.svelte";

  let { project, open = null }: { project: Project; open?: string | null } = $props();
  let list = $state.raw<Visual[]>([]);
  let studio = $state.raw<Revision | null>(null);
  let loading = $state(false);
  let failed = $state(false);
  let version = $state(0);
  let request = 0;
  const drafts = $derived.by(() => {
    void version;
    return !studio && annotations?.listDrafts(project.id);
  });
  const unsent = $derived(drafts ? drafts.drafts.reduce((n, d) => n + d.unsent, 0) : 0);
  async function discard(key: string) {
    const { id } = project;
    if (!await ask("Permanently delete this unreadable draft?", { ok: "Delete", danger: true })) return;
    try { annotations?.discardUnreadable(id, key); version++; }
    catch (e) { err = String(e); }
  }
  let kind = $state<"" | Visual["kind"]>("");
  let thread = $state("");
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));

  async function refresh() {
    const id = project.id;
    const ticket = ++request;
    loading = true;
    try {
      const rows = await api.visualsList(id);
      if (ticket !== request || id !== project.id) return;
      list = rows.filter(v => v.project_id === id && /^[\w-]+$/.test(v.id));
      failed = false;
    } catch (e) {
      if (ticket !== request || id !== project.id) return;
      failed = true;
      err = String(e);
    } finally {
      if (ticket === request) loading = false;
    }
  }
  $effect(() => {
    void projects.visualsTick;
    void refresh();
    return () => { request++; };
  });
  // Opened from a chat or card: show that media once the list has it.
  let wanted = $state(untrack(() => open));
  $effect(() => {
    const v = wanted && list.find(x => x.id === wanted);
    if (!v) return;
    wanted = null;
    studio = revision(v);
  });
  onMount(() => {
    const off = onEvent("remote-reconnected", () => void refresh());
    return () => { void off.then(f => f()); };
  });

  const threads = $derived((projects.threads[project.id] ?? []).filter(t => t.project_id === project.id));
  const threadName = (id: string | null) => {
    const t = threads.find((x) => x.id === id);
    return t ? `${t.number}: ${t.title}` : id ? "Coordinator" : "";
  };
  const shown = $derived(list.filter((v) => v.project_id === project.id && (!kind || v.kind === kind) && (!thread || v.thread_id === thread)));
  const label = { concept: "Concept", progress: "Progress", final: "Final" } as const;
  const statusText = { new: "", approved: "Approved", changes: "Changes asked" } as const;

  let picker: HTMLInputElement | undefined = $state();
  let addKind = $state<Visual["kind"]>("concept");
  let uploading = $state(false);
  async function upload(files: FileList | null) {
    if (!files?.length) return;
    uploading = true;
    err = null;
    const id = project.id;
    try {
      const kind = addKind;
      for (const f of Array.from(files)) await api.visualUpload(id, f, kind, f.name.replace(/\.[^.]+$/, ""));
    } catch (e) {
      err = String(e);
    } finally {
      if (id === project.id) await refresh();
      uploading = false;
      if (picker) picker.value = "";
    }
  }

  async function remove(v: Visual) {
    if (!await ask("Remove this media from Council?", { ok: "Remove", detail: "The original file isn't touched.", danger: true })) return;
    if (failed || !list.some(x => x.id === v.id) || project.id !== v.project_id) return;
    try {
      await api.visualDelete(v.id);
      await refresh();
    } catch (e) { err = String(e); }
  }
</script>

<div class="page wide">
  <div class="row top">
    <h1 class="grow">Visual Studio</h1>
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
  <p class="small muted">Open a preview to compare two images or videos. Models open in the 3D viewer. Review and sign-off stay in the original conversation.</p>
  {#if drafts}
    {#if unsent}<p class="unsent" role="status">{unsent === 1 ? "1 note hasn't" : `${unsent} notes haven't`} been sent to the coordinator. Open {unsent === 1 ? "it" : "them"} below to send.</p>{/if}
    <details class="drafts" open={unsent > 0}>
      <summary>Your notes ({drafts.drafts.length + drafts.unreadable.length})</summary>
      {#if !drafts.available}<p>Storage is unavailable. Some notes may be missing.</p>{/if}
      {#each drafts.drafts as d}
        {@const media = list.find(v => v.project_id === project.id && v.id === d.target.visual_id)}
        <button onclick={() => studio = d.target}>
          {media?.caption || (!media && !failed && !loading ? "Missing media" : "Media")} · {short(d.target.visual_id)}
          {d.target.commit ? " · " + short(d.target.commit) : ""} · {d.notes} {d.notes === 1 ? "note" : "notes"}{d.notes ? d.unsent ? `, ${d.unsent} not sent` : ", sent" : ""}
          {d.saved ? "" : " · Not saved"}{d.canUndo && !d.notes ? " · Undo available" : ""}
        </button>
      {/each}
      {#each drafts.unreadable as key}
        <div>Unreadable draft · {key.split("/").slice(-2).join(" ")} <button onclick={() => discard(key)}>Discard</button></div>
      {/each}
    </details>
  {/if}
  {#if err}<div class="error-box small">{err}</div>{/if}
  {#if failed}
    <p>Could not refresh media. <button onclick={refresh}>Retry</button></p>
  {:else if !shown.length}
    <p class="muted">{loading ? "Loading visuals…" : list.length ? "No media matches these filters." : "No media yet. Use Add media to include a reference."}</p>
  {/if}
  <div class="grid">
    {#each shown as v (v.id)}
      <div class="card tile" class:approved={v.status === "approved"} class:changes={v.status === "changes"}>
        <VisualThumb id={v.id} mime={v.mime} caption={v.caption} size={260} onopen={() => studio = revision(v)} />
        <div class="row small"><span class="chip">{label[v.kind]}</span>{#if statusText[v.status]}<span class="chip st">{statusText[v.status]}</span>{/if}<span class="grow"></span><span class="muted">{new Date(v.created_at).toLocaleString()}</span></div>
        {#if v.before_id && list.some(x => x.id === v.before_id)}<div class="small muted">Before and after: open to compare</div>{/if}
        {#if v.caption}<div class="small cap">{v.caption}</div>{/if}
        {#if v.feedback}<div class="small muted">You said: {v.feedback}</div>{/if}
        <div class="row small">
          {#if v.thread_id && threads.some((t) => t.id === v.thread_id)}
            <button class="ghost link" onclick={() => (app.view = { kind: "thread", id: v.thread_id!, projectId: project.id })}>{threadName(v.thread_id)}</button>
          {:else}<span class="muted">{v.by_label}</span>{/if}
          <span class="grow"></span>
          <button class="ghost small" disabled={failed} onclick={() => remove(v)} title="Remove from Council">Remove</button>
        </div>
      </div>
    {/each}
  </div>
</div>

{#if studio && studio.project_id === project.id}
  <Studio {project} initial={studio} list={failed || (loading && !list.length) ? null : list} close={() => studio = null} {refresh}
    add={() => { studio = null; picker?.click(); }} />
{/if}

<style>
  .unsent { color: var(--warn); margin-block: 14px 0; }
  .drafts { margin-block: 14px; overflow-wrap: anywhere; }
  .drafts summary { cursor: pointer; color: var(--accent); width: fit-content; }
  .drafts button { margin-top: 5px; display: block; max-width: 100%; }
  .tile { min-width: 0; overflow-wrap: anywhere; }
  .tile .row { flex-wrap: wrap; }
  .top select { max-width: 100%; }
  @media (max-width: 600px) { .page { padding: 16px; } }
  .top { gap: 8px; flex-wrap: wrap; padding-right: 36px; }
  .top h1 { min-width: 120px; margin: 0; }
  .top select { width: auto; }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(276px, 100%), 1fr)); gap: 12px; margin-top: 12px; }
  .tile { display: flex; flex-direction: column; gap: 6px; padding: 8px; }
  .tile.approved { border-color: var(--ok, #2a9d55); }
  .tile.changes { border-color: var(--warn); }
  .chip { border: 1px solid var(--border); border-radius: 999px; padding: 0 7px; }
  .st { font-weight: 600; }
  .cap { white-space: pre-wrap; }
  .link { color: var(--accent); padding: 0; }
</style>
