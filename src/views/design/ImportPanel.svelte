<script lang="ts">
  // Imports a folder of design files, after showing what it would change, and keeps the earlier versions.
  import { onMount, tick } from "svelte";
  import { open } from "@tauri-apps/plugin-dialog";
  import { api, isRemote, type Project } from "../../lib/api.svelte";
  import type { ImportPreview } from "../../lib/design/types";
  import type { Studio } from "../../lib/design/studio.svelte";
  import { openLayer } from "../../lib/layers";

  let { studio, project, onclose }: { studio: Studio; project: Project; onclose: () => void } = $props();
  type Work = "check" | "import" | "switch" | "clear";
  const WORKING: Record<Work, string> = {
    check: "Reading and checking the folder. A large one can take a minute.", import: "Copying the files. The version you have open stays until this is done.",
    switch: "Opening the other version…", clear: "Removing Council's copies…",
  };
  /** Rows a group shows before it is asked for more. */
  const STEP = 100;

  // svelte-ignore state_referenced_locally
  let folder = $state(studio.recall("importFolder", ""));
  let preview = $state.raw<ImportPreview | null>(null);
  /** The folder that the preview is about. The field may say something else by now. */
  let checked = "";
  let work = $state<Work | null>(null);
  let stopping = $state(false);
  let error = $state<string | null>(null);
  let done = $state<string | null>(null);
  let clearing = $state(false);
  let shown = $state<Record<string, number>>({});
  let dialog = $state<HTMLDialogElement>();
  let result = $state<HTMLElement>();
  let keep = $state<HTMLButtonElement>();
  let remove = $state<HTMLButtonElement>();
  let gone = false;

  const snapshot = $derived(studio.snapshot);
  const revisions = $derived([...studio.state.revisions].sort((a, b) => b.imported_at - a.imported_at));
  const first = $derived(!studio.state.current);
  const skipped = $derived.by(() => {
    const reasons = new Map<string, string[]>();
    for (const s of preview?.skipped ?? []) reasons.set(s.reason, [...reasons.get(s.reason) ?? [], s.path]);
    return [...reasons];
  });
  const groups = $derived(preview ? [
    { id: "added", title: first ? "Files to import" : "New", note: "", paths: preview.added },
    { id: "changed", title: "Changed", note: "Earlier versions keep the old contents.", paths: preview.changed },
    { id: "renamed", title: "Renamed or moved", note: "", paths: preview.renamed.map(([a, b]) => `${a} → ${b}`) },
    { id: "removed", title: "No longer in the folder", note: "They stay in the earlier versions, and so does everything written about them.", paths: preview.removed },
  ].filter(g => g.paths.length) : []);

  const files = (n: number) => n === 1 ? "1 file" : `${n.toLocaleString()} files`;
  const size = (b: number) => b >= 1e6 ? `${(b / 1e6).toLocaleString(undefined, { maximumFractionDigits: 1 })} MB` : `${Math.max(1, Math.round(b / 1000)).toLocaleString()} KB`;
  const when = (t: number) => new Date(t).toLocaleString(undefined, { dateStyle: "long", timeStyle: "short" });
  const plural = (n: number, one: string, many: string) => `${n.toLocaleString()} ${n === 1 ? one : many}`;

  onMount(() => {
    const opener = document.activeElement as HTMLElement | null;
    dialog!.showModal();
    // Opened after the dialog, so that the layer belongs to it.
    const off = openLayer({ close: escape });
    return () => {
      gone = true;
      off();
      if (work === "check" || work === "import") void api.designCancel(project.id).catch(() => {});
      dialog?.close();
      if (opener?.isConnected) opener.focus({ preventScroll: true });
    };
  });
  /** Escape goes back one step. It never stops an import by accident. */
  function escape() {
    if (clearing) return void leaveClearing();
    if (work === null || work === "check") onclose();
  }

  async function run(kind: Work, job: () => Promise<void>) {
    if (work) return;
    work = kind;
    stopping = false;
    error = done = null;
    try { await job(); }
    catch (e) {
      if (!gone) error = stopping ? null : String(e);
      if (stopping) done = kind === "import" ? "The import was stopped. Nothing was changed." : "Stopped.";
    } finally {
      work = null;
      stopping = false;
    }
    if (gone) return;
    await tick();
    result?.focus();
  }
  async function stop() {
    stopping = true;
    try { await api.designCancel(project.id); } catch (e) { stopping = false; error = String(e); }
  }

  async function choose() {
    error = null;
    let picked: string | null;
    try { picked = await open({ directory: true, multiple: false, title: "Choose the folder with your design files", defaultPath: folder.trim() || undefined }); }
    catch { error = "The folder picker couldn't open. Type or paste the folder's path instead."; return; }
    if (!picked || gone) return;
    folder = picked;
    await check();
  }
  const check = () => run("check", async () => {
    preview = null;
    shown = {};
    checked = folder.trim();
    const next = await api.designPreview(project.id, checked);
    if (gone) return;
    preview = next;
    studio.remember("importFolder", checked);
  });
  const bringIn = () => run("import", async () => {
    await api.designImport(project.id, checked, preview!.revision);
    await studio.load(true);
    preview = null;
    done = "Imported. This version is open now.";
  });
  const switchTo = (id: string) => run("switch", async () => {
    await api.designSwitch(project.id, id);
    await studio.load();
    preview = null; // It compared the folder with the version that was open before.
    done = "This version is open now. Your notes and decisions are the same in every version.";
  });
  const clear = () => run("clear", async () => {
    clearing = false;
    await api.designClear(project.id);
    await studio.load();
    preview = null;
    done = "Council's copies are removed. Notes, decisions and the source folder are untouched.";
  });
  /** The open version again, though Council's own copies of it no longer match. */
  const repair = $derived(!!preview && !preview.same && preview.revision === studio.state.current);
  async function askClear() { clearing = true; await tick(); keep?.focus(); }
  async function leaveClearing() { clearing = false; await tick(); remove?.focus(); }
</script>

{#snippet listing(id: string, paths: string[])}
  <ul>{#each paths.slice(0, shown[id] ?? STEP) as p}<li>{p}</li>{/each}</ul>
  {#if paths.length > (shown[id] ?? STEP)}<button class="more" onclick={() => (shown[id] = (shown[id] ?? STEP) + 5 * STEP)}>Show more ({(paths.length - (shown[id] ?? STEP)).toLocaleString()} left)</button>{/if}
{/snippet}

<dialog bind:this={dialog} aria-labelledby="import-title" oncancel={e => { e.preventDefault(); escape(); }}>
  <header>
    <h2 id="import-title">Design files</h2>
    <button onclick={onclose} disabled={work !== null && work !== "check"}>Close</button>
  </header>

  <section aria-label="Import a folder">
    {#if isRemote}
      <p>Files can only be imported on the computer that runs Council, because the folder is there. You can still read everything here and open another version.</p>
    {:else}
      <p>Choose the folder with your game's design pages, recipes, art and studies. Council keeps its own copy, changes nothing in the folder and never writes back.</p>
      <form onsubmit={e => { e.preventDefault(); if (folder.trim()) void check(); }}>
        <label for="import-folder">Folder</label>
        <div class="pick">
          <input id="import-folder" type="text" bind:value={folder} disabled={work !== null} spellcheck="false" autocomplete="off" />
          <button type="button" onclick={choose} disabled={work !== null}>Choose…</button>
          <button type="submit" class:primary={!preview} disabled={work !== null || !folder.trim()}>Check folder</button>
        </div>
      </form>
    {/if}
    {#if error}<div class="error-box" role="alert">{error}</div>{/if}
    <div role="status">
      {#if work}
        <div class="working">
          <span class="bar" aria-hidden="true"></span>
          <p>{stopping ? "Stopping…" : WORKING[work]}</p>
          {#if work === "check" || work === "import"}<button onclick={stop} disabled={stopping}>Cancel</button>{/if}
        </div>
      {/if}
    </div>
    {#if done && !work}<p class="done" bind:this={result} tabindex="-1">{done}</p>{/if}
  </section>

  {#if preview && !work}
    <section class="preview" aria-labelledby="import-result">
      <h3 id="import-result" bind:this={result} tabindex="-1">{preview.same ? "Nothing changed" : first ? "Ready to import" : repair ? "Council's copies are damaged" : "What would change"}</h3>
      <p class="muted">{preview.same ? "The folder has the same files as the version that is open." : repair ? "This folder has the same files as the version that is open. Import it again to repair Council's copies." : `${preview.label ? preview.label + ". " : ""}${files(preview.files)}, ${size(preview.bytes)}. Nothing is saved yet.`}</p>
      {#if !preview.same}<div class="act"><button class="primary" onclick={bringIn}>Import {files(preview.files)}</button><button onclick={() => (preview = null)}>Not now</button></div>{/if}
      {#each groups as g (g.id)}
        <details open={g.paths.length <= 8}>
          <summary>{g.title} <span>{g.paths.length.toLocaleString()}</span></summary>
          {#if g.note}<p class="muted">{g.note}</p>{/if}
          {@render listing(g.id, g.paths)}
        </details>
      {/each}
      {#if skipped.length}
        <details open={skipped.length <= 4 && preview.skipped.length <= 12}>
          <summary>Left out <span>{preview.skipped.length.toLocaleString()}</span></summary>
          {#each skipped as [reason, paths] (reason)}<div class="reason"><p>{reason}</p>{@render listing("skipped." + reason, paths)}</div>{/each}
        </details>
      {/if}
    </section>
  {/if}

  {#if snapshot}
    <section aria-labelledby="import-open">
      <h3 id="import-open">In the open version</h3>
      <p>{plural(snapshot.records.length, "record", "records")}, {plural(snapshot.pages.length, "page", "pages")} and {plural(snapshot.media.length, "picture or video", "pictures and videos")}.</p>
      {#if snapshot.problems.length}
        <details>
          <summary>Worth a look <span>{snapshot.problems.length.toLocaleString()}</span></summary>
          <p class="muted">Council left these parts out or wasn't sure about them. Everything else was read.</p>
          <ul class="problems">
            {#each snapshot.problems.slice(0, shown.problems ?? STEP) as p}<li><span>{p.path}</span>{p.reason}</li>{/each}
          </ul>
          {#if snapshot.problems.length > (shown.problems ?? STEP)}<button class="more" onclick={() => (shown.problems = (shown.problems ?? STEP) + 5 * STEP)}>Show more</button>{/if}
        </details>
      {:else}<p class="muted">Every file was read without problems.</p>{/if}
    </section>
  {/if}

  {#if revisions.length}
    <section aria-labelledby="import-versions">
      <h3 id="import-versions">Versions</h3>
      <ol>
        {#each revisions as r (r.id)}
          <li>
            <div><strong>{r.label || "Unnamed version"}</strong><span class="muted">{when(r.imported_at)} · {files(r.files)}, {size(r.bytes)}</span></div>
            {#if r.id === studio.state.current}<span class="now">Open now</span>
            {:else}<button aria-label={`Open ${r.label || "the version"} from ${when(r.imported_at)}`} disabled={work !== null} onclick={() => switchTo(r.id)}>Open</button>{/if}
          </li>
        {/each}
      </ol>
      {#if clearing}
        <div class="confirm" role="group" aria-label="Remove Council's copies?">
          <p><strong>Remove Council's copies of all versions?</strong> Your notes, decisions and the source folder stay. To read the design files here again, import the folder again. Older versions can't be brought back.</p>
          <div class="act"><button class="danger" onclick={clear}>Remove the copies</button><button bind:this={keep} onclick={leaveClearing}>Keep them</button></div>
        </div>
      {:else}<button class="ghost danger away" bind:this={remove} disabled={work !== null} onclick={askClear}>Remove Council's copies…</button>{/if}
    </section>
  {/if}
</dialog>

<style>
  dialog { width: min(720px, calc(100vw - 24px)); max-height: min(88vh, 900px); padding: 0; overflow: auto; color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: 14px; font-size: 15px; line-height: 1.55; }
  dialog::backdrop { background: rgb(0 0 0 / 0.36); }
  header { position: sticky; top: 0; z-index: 1; display: flex; align-items: center; justify-content: space-between; gap: 12px; padding: 16px 28px; background: var(--surface); border-bottom: 1px solid var(--border); }
  h2 { margin: 0; font-size: 19px; }
  h3 { margin: 0 0 4px; font-size: 16px; font-weight: 600; }
  h3:focus, .done:focus { outline: none; }
  section { padding: 22px 28px; }
  section + section { border-top: 1px solid var(--border); }
  section > p { margin: 0 0 12px; max-width: 64ch; }
  button { min-height: 36px; }
  label { display: block; margin-bottom: 6px; font-weight: 550; }
  .pick { display: flex; gap: 8px; flex-wrap: wrap; }
  .pick input { flex: 1 1 260px; width: auto; min-height: 36px; }
  .error-box { margin-top: 14px; }
  .working { display: flex; align-items: center; gap: 14px; margin-top: 18px; }
  .working p { flex: 1; margin: 0; }
  .bar { flex: none; width: 10px; height: 10px; border-radius: 50%; background: var(--accent); animation: breathe 1.4s ease-in-out infinite; }
  @keyframes breathe { 50% { opacity: 0.3; } }
  @media (prefers-reduced-motion: reduce) { .bar { animation: none; } }
  section > .done { margin: 16px 0 0; }
  .preview { background: var(--bg); }
  details { border-top: 1px solid var(--border); padding: 10px 0; }
  summary { cursor: pointer; font-weight: 550; padding: 4px 0; }
  summary:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; border-radius: 4px; }
  summary span { color: var(--muted); font-weight: 400; margin-left: 6px; }
  details p { margin: 4px 0 6px; }
  ul, ol { list-style: none; margin: 0; padding: 0; }
  li { overflow-wrap: anywhere; }
  details li { padding: 3px 0; font-size: 14px; }
  .reason { margin: 8px 0 14px; }
  .reason ul { color: var(--muted); }
  .problems li { padding: 8px 0; }
  .problems span { display: block; color: var(--muted); }
  .more { margin-top: 8px; }
  .act { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 14px; }
  .preview > .act { margin: 4px 0 20px; }
  ol li { display: flex; align-items: center; gap: 12px; padding: 10px 0; }
  ol li + li { border-top: 1px solid var(--border); }
  ol div { flex: 1; min-width: 0; }
  ol div span { display: block; font-size: 14px; }
  .now { color: var(--muted); }
  .away { margin: 10px 0 0 -12px; }
  .confirm { margin-top: 14px; padding: 16px 18px; border: 1px solid var(--border); border-radius: 10px; background: var(--bg); }
  .confirm p { margin: 0; }
  @media (max-width: 560px) { header { padding: 14px 18px; } section { padding: 18px; } }
</style>
