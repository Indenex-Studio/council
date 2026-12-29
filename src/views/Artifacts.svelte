<script lang="ts">
  import { app } from "../lib/state.svelte";
  import { autoClear } from "../lib/flash.svelte";
  import { artifacts, kindLabel } from "../lib/artifacts.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import { api, type Artifact, type ArtifactKind } from "../lib/api.svelte";

  let { projectId = null }: { projectId?: string | null } = $props();
  let projectList = $state<Artifact[]>([]);
  const rows = $derived(projectId ? projectList : artifacts.list);

  let creating = $state(false);
  let title = $state("");
  let kind = $state<ArtifactKind>("md");
  let lang = $state("");
  let content = $state("");
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));

  $effect(() => {
    if (projectId) void api.artifactsList(projectId).then((l) => (projectList = l));
    else void artifacts.load();
  });

  async function create() {
    err = null;
    try {
      await artifacts.create(title, kind, kind === "code" ? lang || null : null, content, null);
      creating = false;
      title = content = lang = "";
    } catch (e) {
      err = String(e);
    }
  }
  async function fromFile(e: Event) {
    const f = (e.currentTarget as HTMLInputElement).files?.[0];
    if (!f) return;
    content = await f.text();
    title ||= f.name;
    const ext = f.name.split(".").pop()?.toLowerCase() ?? "";
    const map: Record<string, ArtifactKind> = { html: "html", htm: "html", md: "md", svg: "svg", mmd: "mermaid", csv: "csv" };
    kind = map[ext] ?? "code";
    if (kind === "code") lang = ext;
  }
  const when = (t: number) => new Date(t).toLocaleString(undefined, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
</script>

<div class="page wide">
  <div class="row">
    <div class="grow">
      <h1>Artifacts</h1>
      <p class="muted small">{projectId ? "This project's artifacts. Workers and the coordinator add to these from milestone 6." : "Pages, documents, code, diagrams and tables saved from chats, with every version kept."}</p>
    </div>
    {#if projectId}<button onclick={() => (app.view = { kind: "artifacts" })}>All artifacts</button>
    {:else}<button class="primary" onclick={() => (creating = !creating)}>{creating ? "Cancel" : "New artifact"}</button>{/if}
  </div>

  {#if creating}
    <div class="card form">
      <div class="row">
        <input type="text" class="grow" placeholder="Title" bind:value={title} aria-label="Title" />
        <select bind:value={kind} aria-label="Kind" class="kind">
          {#each Object.entries(kindLabel) as [k, l] (k)}<option value={k}>{l}</option>{/each}
        </select>
        {#if kind === "code"}<input type="text" class="lang" placeholder="language" bind:value={lang} aria-label="Language" />{/if}
      </div>
      <textarea rows="8" class="mono" bind:value={content} placeholder="Paste content, or pick a file" aria-label="Content"></textarea>
      <div class="row">
        <label class="small file">From a file… <input type="file" onchange={fromFile} /></label>
        <span class="grow"></span>
        <button class="primary" onclick={create} disabled={!title.trim()}>Create</button>
      </div>
      {#if err}<div class="error-box small">{err}</div>{/if}
    </div>
  {/if}

  <table class="list">
    <thead><tr><th>Title</th><th>Kind</th><th>Author</th><th>Versions</th><th>Last change</th></tr></thead>
    <tbody>
      {#each rows as a (a.id)}
        <tr class:on={artifacts.openId === a.id} onclick={() => artifacts.show(a.id)}>
          <td><button class="ghost t" onclick={() => artifacts.show(a.id)}>{a.title}</button></td>
          <td class="muted">{kindLabel[a.kind]}{a.lang ? ` · ${a.lang}` : ""}</td>
          <td><span class="row">{#if a.author_backend === "claude" || a.author_backend === "codex"}<BackendMark kind={a.author_backend} size={13} />{/if}{a.author_label}</span></td>
          <td class="muted">{a.latest}</td>
          <td class="muted">{when(a.updated_at)}</td>
        </tr>
      {:else}
        <tr><td colspan="5" class="muted small">No artifacts yet. Use “Open as artifact” on a reply, or create one here.</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .wide { max-width: 1100px; }
  .form { display: flex; flex-direction: column; gap: 8px; margin: 12px 0; }
  .kind { width: auto; }
  .lang { width: 120px; }
  .file input { display: none; }
  .file { color: var(--accent); cursor: pointer; }
  .list { width: 100%; border-collapse: collapse; margin-top: 16px; font-size: 13.5px; }
  .list th { text-align: left; color: var(--muted); font-weight: 500; font-size: 12px; border-bottom: 1px solid var(--border); padding: 6px 8px; }
  .list td { padding: 6px 8px; border-bottom: 1px solid var(--border); cursor: pointer; }
  .list tr:hover td, .list tr.on td { background: var(--hover); }
  .t { border: none; padding: 0; font-weight: 600; text-align: left; }
</style>
