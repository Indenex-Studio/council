<script lang="ts">
  import { ask } from "../lib/ask";
  import { dropProblem } from "../lib/images.svelte";
  import { autoClear } from "../lib/flash.svelte";
  import { app } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { api, isRemote, type Project } from "../lib/api.svelte";
  import { openFile } from "../lib/openOutside";

  let { project }: { project: Project } = $props();
  let over = $state(false);
  let busy = $state<string | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  const files = $derived(projects.files[project.id] ?? []);

  $effect(() => {
    void projects.loadFiles(project.id);
  });

  function toBase64(buf: ArrayBuffer): string {
    const bytes = new Uint8Array(buf);
    let bin = "";
    for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    return btoa(bin);
  }
  async function upload(list: FileList | null | undefined) {
    if (!list) return;
    err = null;
    for (const f of Array.from(list)) {
      busy = `Uploading ${f.name}…`;
      try {
        await api.fileUpload(project.id, f.name, toBase64(await f.arrayBuffer()));
      } catch (e) {
        err = String(e);
      }
    }
    busy = null;
    await projects.loadFiles(project.id);
  }
  function show(name: string) {
    projects.openFile = { projectId: project.id, name };
    app.rightOpen = true;
    app.rightTab = "file";
  }
  async function remove(name: string) {
    const { id } = project;
    if (!await ask(`Delete ${name} from this project's files?`, { ok: "Delete", danger: true })) return;
    await projects.run(() => api.fileDelete(id, name));
    if (projects.openFile?.projectId === id && projects.openFile.name === name) projects.openFile = null;
    await projects.loadFiles(id);
  }
  const size = (n: number) => (n < 1024 ? `${n} B` : n < 1048576 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1048576).toFixed(1)} MB`);
</script>

<div class="page">
  <h1>Files</h1>
  <p class="muted small">Shared with this project's workers (and its coordinator from milestone 6). Up to 25 MB each.</p>

  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="drop" class:over ondragover={(e) => { e.preventDefault(); over = true; }} ondragleave={() => (over = false)} ondrop={(e) => { e.preventDefault(); over = false; void upload(e.dataTransfer?.files); err = dropProblem(e) || err; }}>
    Drop files here, or <label class="pick">choose files<input type="file" multiple onchange={(e) => upload(e.currentTarget.files)} /></label>
    {#if busy}<div class="small muted">{busy}</div>{/if}
  </div>
  {#if err}<div class="error-box small">{err}</div>{/if}

  <table class="list">
    <tbody>
      {#each files as f (f.name)}
        <tr class:on={projects.openFile?.name === f.name}>
          <td><button class="ghost t" onclick={() => show(f.name)}>{f.name}</button></td>
          <td class="muted small">{f.kind}</td>
          <td class="muted small">{size(f.size)}</td>
          <td class="right">{#if !isRemote}<button class="ghost small" onclick={() => openFile(project.id, f.name)}>Open</button>{/if}<button class="ghost small danger" onclick={() => remove(f.name)}>Delete</button></td>
        </tr>
      {:else}
        <tr><td class="muted small">No files yet.</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .drop { border: 2px dashed var(--border); border-radius: 10px; padding: 24px; text-align: center; color: var(--muted); margin: 12px 0; }
  .drop.over { border-color: var(--accent); background: var(--selected); }
  .pick { color: var(--accent); cursor: pointer; }
  .pick input { display: none; }
  .list { width: 100%; border-collapse: collapse; }
  .list td { border-bottom: 1px solid var(--border); padding: 5px 6px; }
  .list tr.on td { background: var(--hover); }
  .t { border: none; padding: 0; text-align: left; font-weight: 600; }
  .right { text-align: right; white-space: nowrap; }
</style>
