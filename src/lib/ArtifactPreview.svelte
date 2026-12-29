<script lang="ts">
  import { onDestroy } from "svelte";
  import { autoClear } from "./flash.svelte";
  import { save } from "@tauri-apps/plugin-dialog";
  import { api, isRemote, type Artifact, type ArtifactVersion } from "./api.svelte";
  import { artifacts, kindLabel } from "./artifacts.svelte";
  import { app } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import BackendMark from "./BackendMark.svelte";
  import Markdown from "./Markdown.svelte";
  import ZoomImage from "./ZoomImage.svelte";
  import CodeView from "./CodeView.svelte";
  import CsvTable from "./CsvTable.svelte";

  let { id, popout = false }: { id: string; popout?: boolean } = $props();

  let a = $state<Artifact | null>(null);
  let versions = $state<ArtifactVersion[]>([]);
  let n = $state(0);
  let content = $state("");
  let url = $state<string | null>(null);
  let mode = $state<"preview" | "source" | "diff" | "edit" | "ask">("preview");
  let diffFrom = $state(0);
  let diff = $state("");
  let draft = $state("");
  let note = $state("");
  let msg = $state<string | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => (a ? err : null), () => (err = null));

  async function load(keepVersion = false) {
    err = null;
    try {
      const v = await api.artifactGet(id);
      a = v.artifact;
      versions = v.versions;
      if (!keepVersion || !versions.some((x) => x.n === n)) n = v.artifact.latest;
      await loadVersion();
    } catch (e) {
      err = String(e);
    }
  }
  async function loadVersion() {
    if (!a) return;
    const cur = a;
    content = await api.artifactRead(cur.id, n);
    url = ["html", "mermaid", "svg"].includes(cur.kind) ? await api.artifactPreviewUrl(cur.id, n) : null;
    diffFrom = Math.max(1, n - 1);
  }
  $effect(() => {
    void id;
    mode = "preview";
    void load();
  });
  // Reload when the list changes (a new version may have arrived).
  $effect(() => {
    const listed = artifacts.list.find((x) => x.id === id);
    if (listed && a && listed.latest !== a.latest) void load();
  });

  async function pickVersion(v: number) {
    n = v;
    mode = "preview";
    await loadVersion();
  }
  async function showDiff() {
    if (!a) return;
    diff = await api.artifactDiff(a.id, diffFrom, n);
    mode = "diff";
  }
  async function copy() {
    await navigator.clipboard?.writeText(content);
    flash("Copied");
  }
  async function download() {
    if (!a) return;
    const ext = { html: "html", md: "md", svg: "svg", mermaid: "mmd", csv: "csv", code: "txt" }[a.kind];
    if (isRemote) {
      // On a paired device: the browser's own download.
      const link = document.createElement("a");
      link.href = URL.createObjectURL(new Blob([content], { type: "text/plain" }));
      link.download = `${a.title.replace(/[^\w.-]+/g, "_")}.${ext}`;
      link.click();
      setTimeout(() => URL.revokeObjectURL(link.href), 5000);
      return;
    }
    const path = await save({ defaultPath: `${a.title.replace(/[^\w.-]+/g, "_")}.${ext}` });
    if (!path) return;
    await run(() => api.artifactExport(a!.id, n, path), "Saved");
  }
  async function saveEdit() {
    if (!a) return;
    await run(async () => {
      await api.artifactSave(a!.id, draft, note.trim() || "Edited by hand");
      note = "";
      await artifacts.load();
      await load();
      mode = "preview";
    }, "Saved as a new version");
  }
  async function askChange() {
    if (!a || !note.trim()) return;
    await run(async () => {
      await artifacts.askToChange(a!, n, note);
      note = "";
      mode = "preview";
    }, "Sent. The reply becomes the next version.");
  }
  async function run(f: () => Promise<unknown>, ok: string) {
    err = null;
    try {
      await f();
      flash(ok);
    } catch (e) {
      err = String(e);
    }
  }
  function flash(t: string) {
    msg = t;
    setTimeout(() => (msg = null), 2000);
  }
  let sourceRequest = 0;
  onDestroy(() => { sourceRequest++; });
  async function openSource() {
    if (!a?.chat_id || a.id !== id) return;
    const source = a.chat_id;
    const route = app.view;
    const request = ++sourceRequest;
    const current = () => request === sourceRequest && route === app.view && a?.id === id && a?.chat_id === source;
    err = null;
    try {
      const info = await api.chatInfo(source);
      if (!current()) return;
      if (info.id !== source || (info.project_id && info.kind !== "group")) throw new Error("Invalid source chat");
      if (info.project_id) {
        // ProjectGroup owns the read and verifies the association again.
        app.view = { kind: "project", id: info.project_id, section: "group", chat: source };
      } else {
        app.view = { kind: "ask" };
        await chat.open(source, null);
      }
    } catch (e) {
      if (current()) err = String(e);
    }
  }
</script>

{#if err && !a}
  <div class="error-box small">{err}</div>
{:else if a}
  <div class="art">
    <div class="head">
      <div class="row">
        <strong class="grow title" title={a.title}>{a.title}</strong>
        <select aria-label="Version" value={n} onchange={(e) => pickVersion(Number(e.currentTarget.value))} class="ver">
          {#each versions as v (v.n)}<option value={v.n}>v{v.n}{v.n === a.latest ? " (latest)" : ""}</option>{/each}
        </select>
      </div>
      <div class="row small muted meta">
        {#if a.author_backend === "claude" || a.author_backend === "codex"}<BackendMark kind={a.author_backend} size={13} />{/if}
        <span>{kindLabel[a.kind]}{a.lang ? ` · ${a.lang}` : ""} · by {a.author_label || "you"}</span>
        {#if a.chat_id && !popout}<button class="ghost link" onclick={openSource}>from chat</button>{/if}
        {#if versions.find((v) => v.n === n)?.note}<span>· {versions.find((v) => v.n === n)?.note}</span>{/if}
      </div>
      <div class="row tools small">
        <button class="ghost" class:on={mode === "preview"} onclick={() => (mode = "preview")}>Preview</button>
        {#if a.kind !== "code" && a.kind !== "csv"}<button class="ghost" class:on={mode === "source"} onclick={() => (mode = "source")}>Source</button>{/if}
        {#if versions.length > 1}<button class="ghost" class:on={mode === "diff"} onclick={showDiff}>Changes</button>{/if}
        <button class="ghost" class:on={mode === "edit"} onclick={() => { draft = content; mode = "edit"; }}>Edit</button>
        {#if a.source_kind === "message"}<button class="ghost" class:on={mode === "ask"} onclick={() => (mode = "ask")}>Ask to change…</button>{/if}
        <span class="grow"></span>
        <button class="ghost" onclick={copy} title="Copy">Copy</button>
        <button class="ghost" onclick={download} title="Save a copy">Download</button>
        {#if !isRemote}<button class="ghost" onclick={() => run(() => api.artifactOpenExternal(a!.id, n), "Opened")} title="Open a copy in your browser or default app">Open</button>{/if}
        {#if !popout && !isRemote}<button class="ghost" onclick={() => run(() => api.panePopout(a!.id), "Opened in a window")} title="Open in its own window">⧉</button>{/if}
      </div>
    </div>

    {#if msg}<div class="small ok-text">{msg}</div>{/if}
    {#if err}<div class="error-box small">{err}</div>{/if}

    <div class="body">
      {#if mode === "preview"}
        {#if (a.kind === "html" || a.kind === "mermaid") && url}
          <!-- Opaque origin: scripts run, but no same-origin, top navigation, popups or forms. -->
          <iframe title={a.title} src={url} sandbox="allow-scripts" referrerpolicy="no-referrer" class="frame"></iframe>
        {:else if a.kind === "svg" && url}
          <div class="img"><ZoomImage src={url} alt={a.title} vector /></div>
        {:else if a.kind === "md"}
          <div class="doc"><Markdown text={content} /></div>
        {:else if a.kind === "csv"}
          <CsvTable text={content} />
        {:else}
          <CodeView code={content} lang={a.lang} />
        {/if}
      {:else if mode === "source"}
        <CodeView code={content} lang={a.kind === "html" || a.kind === "svg" ? "xml" : a.kind === "md" ? "markdown" : null} />
      {:else if mode === "diff"}
        <div class="row small diffbar">
          Changes from
          <select aria-label="Compare from version" bind:value={diffFrom} onchange={showDiff} class="ver">
            {#each versions.filter((v) => v.n !== n) as v (v.n)}<option value={v.n}>v{v.n}</option>{/each}
          </select>
          to v{n}
        </div>
        <pre class="diff">{#each diff.split("\n") as line, i (i)}<span class:add={line.startsWith("+") && !line.startsWith("+++")} class:del={line.startsWith("-") && !line.startsWith("---")} class:hunk={line.startsWith("@@")}>{line}
</span>{/each}</pre>
      {:else if mode === "edit"}
        <textarea class="editor mono" bind:value={draft} aria-label="Artifact content" spellcheck="false"></textarea>
        <div class="row">
          <input type="text" class="grow" placeholder="What changed (optional)" bind:value={note} aria-label="Change note" />
          <button class="primary" onclick={saveEdit} disabled={draft === content}>Save as v{a.latest + 1}</button>
        </div>
      {:else if mode === "ask"}
        <p class="small muted">Your note and this version go back to {a.author_label} in the chat it came from. When it replies, the code in its answer becomes v{a.latest + 1}.</p>
        <textarea rows="4" bind:value={note} placeholder="e.g. Make the header sticky and use a dark theme" aria-label="Requested change"></textarea>
        <div class="row"><span class="grow"></span><button class="primary" onclick={askChange} disabled={!note.trim()}>Send</button></div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .art { display: flex; flex-direction: column; height: 100%; gap: 8px; min-height: 0; }
  .head { display: flex; flex-direction: column; gap: 4px; }
  .title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-size: 15px; }
  .ver { width: auto; padding: 2px 6px; }
  .meta { gap: 6px; flex-wrap: wrap; }
  .link { padding: 0 4px; color: var(--accent); }
  .tools { flex-wrap: wrap; gap: 0; border-bottom: 1px solid var(--border); padding-bottom: 4px; }
  .tools button { padding: 2px 8px; }
  .tools .on { background: var(--selected); }
  .body { flex: 1; min-height: 0; overflow: auto; display: flex; flex-direction: column; gap: 8px; }
  .frame { flex: 1; width: 100%; min-height: 360px; border: 1px solid var(--border); border-radius: 6px; background: #fff; }
  .img { background: repeating-conic-gradient(#ddd 0 25%, #fff 0 50%) 0 0 / 16px 16px; border-radius: 6px; padding: 12px; }
  .img :global(.zoomable) { margin: auto; }
  .doc { padding: 4px 2px; }
  .editor { flex: 1; min-height: 300px; resize: vertical; font-size: 12.5px; }
  .diff { font-family: var(--mono); font-size: 12px; background: var(--code-bg); padding: 8px; border-radius: 6px; margin: 0; overflow: auto; }
  .diff .add { background: color-mix(in srgb, var(--ok) 18%, transparent); display: block; }
  .diff .del { background: color-mix(in srgb, var(--bad) 18%, transparent); display: block; }
  .diff .hunk { color: var(--muted); display: block; }
  .diffbar { gap: 6px; }
  .ok-text { color: var(--ok); }
</style>
