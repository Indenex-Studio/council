<script lang="ts">
  import { onDestroy } from "svelte";
  import { autoClear } from "./flash.svelte";
  import { save } from "@tauri-apps/plugin-dialog";
  import { api, isRemote, type Artifact, type ArtifactVersion } from "./api.svelte";
  import { ArtifactDraft, artifacts, kindLabel } from "./artifacts.svelte";
  import { app } from "./state.svelte";
  import { chat, chatAccessLost } from "./chat.svelte";
  import BackendMark from "./BackendMark.svelte";
  import Markdown from "./Markdown.svelte";
  import CodeView from "./CodeView.svelte";
  import CsvTable from "./CsvTable.svelte";

  let { id, popout = false }: { id: string; popout?: boolean } = $props();

  let a = $state<Artifact | null>(null);
  let versions = $state<ArtifactVersion[]>([]);
  let n = $state(0);
  let content = $state("");
  let loaded = $state(0);
  const ready = $derived(n > 0 && loaded === n);
  let url = $state<string | null>(null);
  let display = $state<"preview" | "source" | "diff">("preview");
  let draft = $state.raw(new ArtifactDraft("", null, null));
  const mode = $derived(draft.mode ?? display);
  let diffFrom = $state(0);
  let diff = $state("");
  let msg = $state<string | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => (a ? err : null), () => (err = null));

  const listed = $derived(artifacts.choices.find(row => row.id === id));
  const latest = $derived(listed?.latest);
  const title = $derived(listed?.title);
  let metadataRequest = 0;
  let destroyed = false;
  function loadError(e: unknown) {
    if (chatAccessLost(e) || /no artifact with id|mismatched artifact/i.test(String(e))) {
      artifacts.forgetArtifact(id);
      a = null;
    }
    err = String(e);
  }
  async function load() {
    const target = id;
    const request = ++metadataRequest;
    err = null;
    try {
      const v = await api.artifactGet(target);
      if (request !== metadataRequest || target !== id) return;
      if (v.artifact.id !== target || (listed && (listed.project_id !== v.artifact.project_id ||
          listed.chat_id !== v.artifact.chat_id))) throw new Error("Mismatched artifact");
      if (a && a.latest > v.artifact.latest) return;
      // Follow the latest version without displacing history, a diff or a draft.
      if (!a) {
        draft = artifacts.draftFor(v.artifact);
        n = draft.mode ? draft.version : v.artifact.latest;
      } else if (n === a.latest && (mode === "preview" || mode === "source")) n = v.artifact.latest;
      a = v.artifact;
      versions = v.versions;
    } catch (e) {
      if (request === metadataRequest && target === id) loadError(e);
    }
  }
  // Depend on the listed revision, never on the result of artifactGet. A
  // newer read than the catalog must not trigger a reload loop.
  $effect(() => {
    void latest;
    void title;
    void load();
    return () => { metadataRequest++; };
  });

  const kind = $derived(a?.kind);
  $effect(() => {
    if (!kind || !n) return;
    const target = id, version = n;
    let active = true;
    const current = () => active && id === target && n === version;
    const failed = (e: unknown) => { if (current()) loadError(e); };
    loaded = 0;
    content = "";
    url = null;
    diffFrom = Math.max(1, version - 1);
    void api.artifactRead(target, version).then(text => {
      if (!current()) return;
      content = text;
      loaded = version;
    }, failed);
    if (["html", "mermaid", "svg"].includes(kind)) {
      void api.artifactPreviewUrl(target, version).then(src => { if (current()) url = src; }, failed);
    }
    return () => { active = false; };
  });

  function show(next: typeof display) {
    draft.mode = null;
    display = next;
  }
  function begin(next: "edit" | "ask") {
    if (draft.version !== n) {
      draft.text = null;
      draft.request = draft.note = "";
      draft.version = n;
    }
    if (next === "edit") draft.text ??= content;
    draft.mode = next;
  }
  function pickVersion(v: number) {
    n = v;
    show("preview");
  }
  async function showDiff() {
    if (!a) return;
    const target = a.id, from = diffFrom, to = n, previous = mode;
    const result = await api.artifactDiff(target, from, to);
    if (id !== target || n !== to || diffFrom !== from || mode !== previous) return;
    diff = result;
    show("diff");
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
    const { text, note, version } = draft;
    if (!a || text === null) return;
    await run(async () => {
      const saved = await api.artifactSave(a!.id, text, note.trim() || "Edited by hand");
      if (draft.revoked || draft.version !== version || draft.text !== text || draft.note !== note) return;
      draft.text = null;
      draft.note = "";
      if (mode !== "edit") return;
      n = saved;
      show("preview");
      if (!destroyed) await load();
    }, "Saved as a new version");
  }
  async function askChange() {
    if (!a || !draft.request.trim()) return;
    const { request, version } = draft;
    await run(async () => {
      await artifacts.askToChange(a!, n, request);
      if (draft.revoked || draft.version !== version || draft.request !== request) return;
      draft.request = "";
      if (mode === "ask") show("preview");
    }, "Sent. The reply becomes the next version.");
  }
  async function run(f: () => Promise<unknown>, ok: string) {
    err = null;
    try {
      await f();
      flash(ok);
    } catch (e) {
      loadError(e);
    }
  }
  function flash(t: string) {
    msg = t;
    setTimeout(() => (msg = null), 2000);
  }
  let sourceRequest = 0;
  onDestroy(() => { destroyed = true; sourceRequest++; });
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
{:else if a && !draft.revoked}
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
        <button class="ghost" class:on={mode === "preview"} onclick={() => show("preview")}>Preview</button>
        {#if a.kind !== "code" && a.kind !== "csv"}<button class="ghost" class:on={mode === "source"} onclick={() => show("source")}>Source</button>{/if}
        {#if versions.length > 1}<button class="ghost" class:on={mode === "diff"} onclick={showDiff}>Changes</button>{/if}
        <button class="ghost" class:on={mode === "edit"} disabled={!ready} onclick={() => begin("edit")}>Edit</button>
        {#if a.source_kind === "message"}<button class="ghost" class:on={mode === "ask"} disabled={!ready} onclick={() => begin("ask")}>Ask to change…</button>{/if}
        <span class="grow"></span>
        <button class="ghost" disabled={!ready} onclick={copy} title="Copy">Copy</button>
        <button class="ghost" disabled={!ready} onclick={download} title="Save a copy">Download</button>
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
          <div class="img"><img src={url} alt={a.title} /></div>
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
      {:else if mode === "edit" && ready}
        <textarea class="editor mono" bind:value={draft.text} aria-label="Artifact content" spellcheck="false"></textarea>
        <div class="row">
          <input type="text" class="grow" placeholder="What changed (optional)" bind:value={draft.note} aria-label="Change note" />
          <button class="primary" onclick={saveEdit} disabled={draft.text === content}>Save as v{a.latest + 1}</button>
        </div>
      {:else if mode === "ask" && ready}
        <p class="small muted">Your note and this version go back to {a.author_label} in the chat it came from. When it replies, the code in its answer becomes v{a.latest + 1}.</p>
        <textarea rows="4" bind:value={draft.request} placeholder="e.g. Make the header sticky and use a dark theme" aria-label="Requested change"></textarea>
        <div class="row"><span class="grow"></span><button class="primary" onclick={askChange} disabled={!draft.request.trim()}>Send</button></div>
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
  .img img { max-width: 100%; display: block; margin: auto; }
  .doc { padding: 4px 2px; }
  .editor { flex: 1; min-height: 300px; resize: vertical; font-size: 12.5px; }
  .diff { font-family: var(--mono); font-size: 12px; background: var(--code-bg); padding: 8px; border-radius: 6px; margin: 0; overflow: auto; }
  .diff .add { background: color-mix(in srgb, var(--ok) 18%, transparent); display: block; }
  .diff .del { background: color-mix(in srgb, var(--bad) 18%, transparent); display: block; }
  .diff .hunk { color: var(--muted); display: block; }
  .diffbar { gap: 6px; }
  .ok-text { color: var(--ok); }
</style>
