<script lang="ts">
  import { ask } from "../lib/ask";
  import { autoClear } from "../lib/flash.svelte";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";
  // A project's knowledge base: decisions, design choices, work done, reviews, notes, chat summaries
  // and the repo's own docs (the source of truth), split into small sections. Search, browse, or ask.
  import { onMount } from "svelte";
  import { app } from "../lib/state.svelte";
  import { madeIt } from "../lib/assistant.svelte";
  import { chat } from "../lib/chat.svelte";
  import { projects } from "../lib/projects.svelte";
  import Markdown from "../lib/Markdown.svelte";
  import { api, onEvent, type KnowledgeAnswer, type KnowledgeEntry, type KnowledgeHit, type KnowledgeOverview, type Project } from "../lib/api.svelte";
  import { openGithub } from "../lib/openOutside";
  import { KINDS, kindInfo, preview, ago } from "../lib/knowledge";

  let { project }: { project: Project } = $props();

  let overview = $state<KnowledgeOverview | null>(null);
  let filter = $state<string>(""); // "" = everything recent, a kind, or "doc"
  let list = $state<KnowledgeEntry[]>([]);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));

  // Search
  let q = $state("");
  let hits = $state<KnowledgeHit[] | null>(null);
  let searchBox: HTMLInputElement | undefined = $state();
  let searchTimer: ReturnType<typeof setTimeout> | undefined;

  // Detail
  let sel = $state<KnowledgeEntry | null>(null);
  let siblings = $state<KnowledgeEntry[]>([]); // the other sections of the same doc file
  let editing = $state(false);
  let draft = $state({ title: "", body: "", tags: "" });

  // Docs outline
  let docFile = $state<string | null>(null);
  let docSections = $state<KnowledgeEntry[]>([]);
  let openFolders = $state<Record<string, boolean>>({});

  // Ask
  let question = $state("");
  let asking = $state(false);
  let answer = $state<(KnowledgeAnswer & { q: string }) | null>(null);
  let answerSaved = $state(false);

  // New entry
  let adding = $state(false);
  let fresh = $state({ kind: "note" as "note" | "decision" | "design", title: "", body: "", tags: "" });

  const counts = $derived(Object.fromEntries(overview?.counts ?? []) as Record<string, number>);
  const total = $derived(Object.entries(counts).reduce((a, [, n]) => a + n, 0));

  const folders = $derived.by(() => {
    const by: Record<string, { path: string; name: string; n: number }[]> = {};
    for (const [path, n] of overview?.docs ?? []) {
      const i = path.lastIndexOf("/");
      const dir = i < 0 ? "(repo root)" : path.slice(0, i);
      (by[dir] ??= []).push({ path, name: i < 0 ? path : path.slice(i + 1), n });
    }
    return Object.entries(by).sort(([a], [b]) => (a === "(repo root)" ? -1 : b === "(repo root)" ? 1 : a.localeCompare(b)));
  });

  async function loadOverview() {
    try {
      overview = await api.knowledgeOverview(project.id);
      if (!filter) list = overview.recent;
    } catch (e) {
      err = String(e);
    }
  }

  async function loadList() {
    if (!filter) {
      list = overview?.recent ?? [];
      return;
    }
    if (filter === "doc") {
      if (docFile) docSections = await api.knowledgeList(project.id, null, docFile);
      return;
    }
    list = await api.knowledgeList(project.id, filter);
  }

  function pick(k: string) {
    filter = filter === k ? "" : k;
    hits = null;
    q = "";
    void loadList();
  }

  function onSearch() {
    clearTimeout(searchTimer);
    const s = q.trim();
    if (!s) {
      hits = null;
      return;
    }
    searchTimer = setTimeout(async () => {
      try {
        hits = await api.knowledgeSearch(project.id, s);
      } catch (e) {
        err = String(e);
      }
    }, 140);
  }

  async function open(e: KnowledgeEntry) {
    sel = e;
    editing = false;
    siblings = e.kind === "doc" && e.source_id ? (e.source_id === docFile ? docSections : await api.knowledgeList(project.id, null, e.source_id)) : [];
  }

  async function openId(id: string) {
    try {
      await open(await api.knowledgeGet(id));
    } catch (e) {
      err = String(e);
    }
  }

  async function openHit(h: KnowledgeHit) {
    if (h.source === "entry") return openId(h.id);
    goSource(h.source === "item" ? "thread" : "chat", h.parent_id);
  }

  /** Jump to where something came from: a worker, the project chat, a group chat or an Ask chat. */
  function goSource(kind: string | null, id: string | null) {
    if (!id) return;
    if (kind === "thread") {
      if ((projects.threads[project.id] ?? []).some((t) => t.id === id)) app.view = { kind: "thread", id, projectId: project.id };
      else app.view = { kind: "project", id: project.id, section: "chat" };
    } else if (kind === "chat") {
      if ((projects.groupChats[project.id] ?? []).some((c) => c.id === id)) app.view = { kind: "project", id: project.id, section: "group", chat: id };
      else {
        app.view = { kind: "ask" };
        void chat.open(id);
      }
    }
  }

  const selIndex = $derived(sel ? siblings.findIndex((s) => s.id === sel!.id) : -1);

  async function openDoc(path: string) {
    docFile = path;
    docSections = await api.knowledgeList(project.id, null, path);
  }

  function startEdit() {
    if (!sel) return;
    draft = { title: sel.title, body: sel.body, tags: sel.tags.join(", ") };
    editing = true;
  }
  const splitTags = (s: string) => s.split(",").map((t) => t.trim()).filter(Boolean);

  async function saveEdit() {
    if (!sel) return;
    sel = await api.knowledgeUpdate(sel.id, draft.title.trim() || sel.title, draft.body, splitTags(draft.tags), sel.pinned);
    editing = false;
  }
  async function togglePin() {
    if (!sel) return;
    sel = await api.knowledgeUpdate(sel.id, sel.title, sel.body, sel.tags, !sel.pinned);
  }
  async function remove() {
    const entry = sel;
    if (!entry || !await ask(`Delete “${entry.title}” from Knowledge?`, { ok: "Delete", danger: true })) return;
    await api.knowledgeDelete(entry.id);
    if (sel?.id === entry.id) sel = null;
  }

  async function addEntry() {
    if (!fresh.body.trim()) return;
    try {
      const e = await api.knowledgeSave({ project_id: project.id, kind: fresh.kind, title: fresh.title.trim(), body: fresh.body, tags: splitTags(fresh.tags), auto_title: !fresh.title.trim() });
      adding = false;
      fresh = { kind: "note", title: "", body: "", tags: "" };
      void open(e);
    } catch (e) {
      err = String(e);
    }
  }

  async function askKnowledge() {
    const s = question.trim();
    if (!s || asking) return;
    asking = true;
    err = null;
    answerSaved = false;
    try {
      answer = { ...(await api.knowledgeAsk(project.id, s)), q: s };
    } catch (e) {
      err = String(e);
    } finally {
      asking = false;
    }
  }
  async function saveAnswer() {
    if (!answer) return;
    const sources = answer.sources.map((s) => `- [${s.n}] ${s.title}`).join("\n");
    await api.knowledgeSave({ project_id: project.id, kind: "note", title: answer.q.slice(0, 120), body: answer.answer + (sources ? `\n\n**Sources**\n${sources}` : ""), tags: ["answer"] });
    answerSaved = true;
  }

  function onKey(e: KeyboardEvent) {
    const typing = (e.target as HTMLElement)?.closest?.("input, textarea, select, [contenteditable]");
    if (e.key === "/" && !typing) {
      e.preventDefault();
      searchBox?.focus();
    } else if (e.key === "Escape" && sel && !editing) sel = null;
    else if (sel && !typing && siblings.length && (e.key === "ArrowRight" || e.key === "ArrowLeft")) {
      const i = selIndex + (e.key === "ArrowRight" ? 1 : -1);
      if (siblings[i]) sel = siblings[i];
    }
  }

  // When the detail covers the list (narrow window), show it from the top and come back to the same place.
  let pageEl: HTMLDivElement | undefined = $state();
  let savedScroll = 0;
  let covered = false;
  $effect(() => {
    if (!pageEl) return;
    const narrow = pageEl.clientWidth <= 900;
    if (sel && narrow && !covered) {
      savedScroll = pageEl.scrollTop;
      pageEl.scrollTop = 0;
      covered = true;
    } else if (!sel && covered) {
      pageEl.scrollTop = savedScroll;
      covered = false;
    }
  });

  /** Split a search snippet into plain and matched parts (matches are wrapped in ⟦ ⟧). */
  function parts(s: string) {
    return s.replace(/[*#`]/g, "").split(/(⟦[^⟧]*⟧)/).filter(Boolean).map((p) => (p.startsWith("⟦") ? { m: true, t: p.slice(1, -1) } : { m: false, t: p }));
  }

  onMount(() => {
    void loadOverview();
    let stop: (() => void) | undefined;
    void onEvent<{ project_id: string }>("knowledge-changed", async (p) => {
      if (p?.project_id && p.project_id !== project.id) return;
      await loadOverview();
      await loadList();
      if (sel) sel = await api.knowledgeGet(sel.id).catch(() => null);
      if (q.trim()) onSearch();
    }).then((u) => (stop = u));
    return () => stop?.();
  });
</script>

<svelte:window onkeydown={onKey} />

<div class="page wide kpage" bind:this={pageEl}>
<div class="kq">
<div class="kn" class:with-detail={!!sel}>
  <div class="main">
    <div class="row top">
      <h1>Knowledge</h1>
      <input class="grow search" type="search" placeholder="Search everything: knowledge, docs, chats, workers   ( / )" bind:value={q} bind:this={searchBox} oninput={onSearch} aria-label="Search Knowledge" />
      <button onclick={() => (adding = !adding)}>{adding ? "Cancel" : "+ Add"}</button>
    </div>

    <form class="ask row" onsubmit={(e) => { e.preventDefault(); void askKnowledge(); }}>
      <span class="spark" aria-hidden="true">✦</span>
      <input class="grow" type="text" placeholder="Ask a quick question, e.g. “how does loot rarity work?”" bind:value={question} aria-label="Ask Knowledge" />
      <MicButton onText={(t) => (question = joinText(question, t))} />
      <button class="primary" disabled={!question.trim() || asking}>{asking ? "Thinking…" : "Ask"}</button>
    </form>

    {#if err}<div class="error-box small">{err} <button class="ghost" onclick={() => (err = null)}>Dismiss</button></div>{/if}

    {#if answer}
      <div class="card answer">
        <div class="row small muted"><span class="grow">Answer to “{answer.q}” · from {answer.account}</span><button class="ghost small" onclick={saveAnswer} disabled={answerSaved}>{answerSaved ? "Saved" : "Save as note"}</button><button class="ghost small" onclick={() => (answer = null)} aria-label="Close answer">×</button></div>
        <Markdown text={answer.answer} />
        {#if answer.sources.length}
          <div class="row wrap small">
            {#each answer.sources as s (s.n)}
              <button class="chip src" style="--k: {kindInfo(s.kind).color}" onclick={() => openId(s.id)}>[{s.n}] {s.title}</button>
            {/each}
          </div>
        {/if}
      </div>
    {/if}

    {#if adding}
      <form class="card add" onsubmit={(e) => { e.preventDefault(); void addEntry(); }}>
        <div class="row">
          <select bind:value={fresh.kind} aria-label="Kind"><option value="note">Note</option><option value="decision">Decision</option><option value="design">Design choice</option></select>
          <input class="grow" type="text" placeholder="Title (optional: Council writes one)" bind:value={fresh.title} aria-label="Title" />
        </div>
        <textarea rows="6" placeholder="Markdown. Keep it short: one idea per entry is easiest to find later." bind:value={fresh.body} aria-label="Body"></textarea>
        <div class="row"><input class="grow" type="text" placeholder="Tags, comma separated (combat, ui, netcode…)" bind:value={fresh.tags} aria-label="Tags" /><MicButton onText={(t) => (fresh.body = joinText(fresh.body, t))} /><button class="primary" disabled={!fresh.body.trim()}>Save</button></div>
      </form>
    {/if}

    {#if total}
      <div class="bar" aria-hidden="true">
        {#each KINDS as k (k)}{#if counts[k]}<span style="flex: {counts[k]}; background: {kindInfo(k).color}" title="{kindInfo(k).label}: {counts[k]}"></span>{/if}{/each}
      </div>
    {/if}
    <div class="row wrap chips">
      <button class="chip" class:on={!filter} onclick={() => pick("")}>Recent</button>
      {#each KINDS as k (k)}
        <button class="chip" class:on={filter === k} style="--k: {kindInfo(k).color}" onclick={() => pick(k)} disabled={!counts[k]}><span class="sw"></span>{kindInfo(k).label} <span class="muted">{counts[k] ?? 0}</span></button>
      {/each}
    </div>

    {#if hits}
      <p class="small muted">{hits.length ? `${hits.length} result${hits.length === 1 ? "" : "s"}` : "Nothing found. Try fewer or different words."}</p>
      <div class="hits">
        {#each hits as h (h.source + h.id)}
          <button class="card hit" style="--k: {kindInfo(h.kind).color}" onclick={() => openHit(h)}>
            <div class="row small"><span class="kind">{h.source === "entry" ? kindInfo(h.kind).one : h.source === "item" ? "Worker / project chat" : "Chat"}</span><span class="grow"></span><span class="muted">{ago(h.at)}</span></div>
            <div class="title">{h.title}</div>
            <div class="small snip">{#each parts(h.snippet) as p, i (i)}{#if p.m}<mark>{p.t}</mark>{:else}{p.t}{/if}{/each}</div>
          </button>
        {/each}
      </div>
    {:else if filter === "doc"}
      <div class="docs">
        <nav class="tree small">
          {#each folders as [dir, files] (dir)}
            <button class="ghost dir" onclick={() => (openFolders[dir] = !(openFolders[dir] ?? dir === "(repo root)"))}>{(openFolders[dir] ?? dir === "(repo root)") ? "▾" : "▸"} {dir} <span class="muted">{files.length}</span></button>
            {#if openFolders[dir] ?? dir === "(repo root)"}
              {#each files as f (f.path)}
                <button class="ghost file" class:on={docFile === f.path} onclick={() => openDoc(f.path)} title={f.path}>{f.name.replace(/\.md$/i, "")} <span class="muted">{f.n}</span></button>
              {/each}
            {/if}
          {:else}
            <p class="muted">No docs indexed yet. Set the project's repo folder; Council reads its root .md files, docs/ and wiki/.</p>
          {/each}
        </nav>
        <div>
          {#if docFile}
            <p class="small muted path">{docFile} · {docSections.length} section{docSections.length === 1 ? "" : "s"}</p>
            <ol class="sections">
              {#each docSections as s, i (s.id)}
                <li><button class="card sec" class:on={sel?.id === s.id} style="--k: {kindInfo('doc').color}" onclick={() => open(s)}><span class="n muted small">{i + 1}</span><span class="grow"><span class="title">{s.title}</span><span class="small muted block">{preview(s.body, 140)}</span></span></button></li>
              {/each}
            </ol>
          {:else}
            <p class="muted">Pick a file. Each one is split into its sections, so you can read the part you need.</p>
          {/if}
        </div>
      </div>
    {:else}
      {#if !list.length}
        <p class="muted">{filter ? "Nothing here yet." : "Nothing yet. Decisions you answer, work workers finish, reviews and your notes collect here automatically; the repo's docs are under Docs."}</p>
      {/if}
      <div class="grid">
        {#each list as e (e.id)}
          <button class="card tile" class:on={sel?.id === e.id} style="--k: {kindInfo(e.kind).color}" onclick={() => open(e)}>
            <div class="row small"><span class="kind">{kindInfo(e.kind).one}</span>{#if e.pinned}<span title="Pinned">📌</span>{/if}<span class="grow"></span><span class="muted">{ago(e.updated_at)}</span></div>
            <div class="title">{e.title}</div>
            <div class="small muted body">{preview(e.body, 170)}</div>
            {#if e.tags.length}<div class="row wrap tags">{#each e.tags.slice(0, 4) as t (t)}<span class="tag">{t}</span>{/each}</div>{/if}
          </button>
        {/each}
      </div>
    {/if}
  </div>

  {#if sel}
    <aside class="detail" style="--k: {kindInfo(sel.kind).color}">
      <div class="row small head">
        <span class="kind">{kindInfo(sel.kind).one}</span>
        {#if siblings.length > 1}
          <button class="ghost small" disabled={selIndex <= 0} onclick={() => (sel = siblings[selIndex - 1])} aria-label="Previous section">‹</button>
          <span class="muted">{selIndex + 1} / {siblings.length}</span>
          <button class="ghost small" disabled={selIndex >= siblings.length - 1} onclick={() => (sel = siblings[selIndex + 1])} aria-label="Next section">›</button>
        {/if}
        <span class="grow"></span>
        <button class="ghost small" onclick={togglePin}>{sel.pinned ? "Unpin" : "Pin"}</button>
        {#if sel.kind !== "doc"}
          {#if !editing}<button class="ghost small" onclick={startEdit}>Edit</button>{/if}
          <button class="ghost small danger" onclick={remove}>Delete</button>
        {/if}
        <button class="ghost small" onclick={() => (sel = null)} aria-label="Close">×</button>
      </div>
      {#if editing}
        <input type="text" bind:value={draft.title} aria-label="Title" />
        <textarea rows="16" bind:value={draft.body} aria-label="Body"></textarea>
        <input type="text" bind:value={draft.tags} placeholder="Tags, comma separated" aria-label="Tags" />
        <div class="row"><span class="grow"></span><button class="ghost" onclick={() => (editing = false)}>Cancel</button><button class="primary" onclick={saveEdit}>Save</button></div>
      {:else}
        <h2>{sel.title}</h2>
        {#if sel.tags.length}<div class="row wrap tags">{#each sel.tags as t (t)}<button class="tag" onclick={() => { q = t; onSearch(); }}>{t}</button>{/each}</div>{/if}
        <div class="md"><Markdown text={sel.body} /></div>
        <div class="small muted meta">
          {#if sel.kind === "doc"}From the repo: <code>{sel.source_id}</code> · changes come from the file itself.
          {:else}
            {sel.by_label ? `By ${sel.by_label} · ` : ""}{new Date(sel.created_at).toLocaleString()}{sel.updated_at !== sel.created_at ? ` · edited ${ago(sel.updated_at)}` : ""}
            {#if sel.source_kind === "thread" || sel.source_kind === "chat"} · <button class="ghost link small" onclick={() => madeIt(sel!) ? (app.view = { kind: "assistant" }) : goSource(sel!.source_kind, sel!.source_id)}>Open where it came from</button>{/if}
            {#if sel.source_url} · <button class="ghost link small" onclick={() => openGithub(sel!.source_url!)}>Open on GitHub</button>{/if}
          {/if}
        </div>
      {/if}
    </aside>
  {/if}
</div>
</div>
</div>

<style>
  .kpage { max-width: none; }
  .kq { container-type: inline-size; min-height: 100%; }
  .kn { display: grid; grid-template-columns: minmax(0, 1fr); gap: 16px; }
  .kn.with-detail { grid-template-columns: minmax(0, 1fr) minmax(320px, 42%); }
  .main { min-width: 0; display: flex; flex-direction: column; gap: 10px; }
  .top { gap: 10px; padding-right: 36px; flex-wrap: wrap; }
  .top h1 { margin: 0; }
  .search { font-size: 14px; min-width: 220px; order: 3; flex-basis: 100%; }
  @container (min-width: 900px) { .search { order: 0; flex-basis: auto; } }
  .ask { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); padding: 4px 4px 4px 10px; }
  .ask input { border: 0; background: transparent; box-shadow: none; }
  .spark { color: var(--accent); }
  .answer { border-left: 3px solid var(--accent); display: flex; flex-direction: column; gap: 6px; }
  .add { display: flex; flex-direction: column; gap: 8px; }
  .add select { width: auto; }
  .wrap { flex-wrap: wrap; }
  .bar { display: flex; height: 6px; border-radius: 3px; overflow: hidden; gap: 1px; }
  .chips { gap: 6px; }
  .chip { border: 1px solid var(--border); border-radius: 999px; padding: 2px 10px; background: transparent; font-size: 12.5px; display: inline-flex; align-items: center; gap: 5px; }
  .chip.on { background: var(--selected); border-color: var(--k, var(--accent)); }
  .chip:disabled { opacity: 0.45; }
  .sw { width: 8px; height: 8px; border-radius: 50%; background: var(--k); }
  .src { border-color: var(--k); }
  .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(240px, 1fr)); gap: 10px; }
  .tile, .hit, .sec { text-align: left; border-left: 4px solid var(--k); padding: 10px 12px; display: flex; flex-direction: column; gap: 4px; cursor: pointer; font: inherit; color: inherit; }
  .tile:hover, .hit:hover, .sec:hover { background: var(--hover); }
  .tile.on, .sec.on { background: var(--selected); }
  .kind { color: var(--k); font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em; font-size: 11px; }
  .title { font-weight: 600; line-height: 1.3; }
  .body { line-height: 1.4; overflow: hidden; display: -webkit-box; -webkit-line-clamp: 4; line-clamp: 4; -webkit-box-orient: vertical; }
  .tags { gap: 4px; }
  .tag { font-size: 11px; border-radius: 4px; padding: 0 6px; background: var(--hover); border: 0; color: var(--muted); }
  .hits { display: flex; flex-direction: column; gap: 8px; }
  .snip { line-height: 1.45; color: var(--muted); }
  mark { background: color-mix(in srgb, var(--accent) 28%, transparent); color: inherit; border-radius: 2px; padding: 0 1px; }
  .docs { display: grid; grid-template-columns: minmax(180px, 240px) minmax(0, 1fr); gap: 14px; align-items: start; }
  .tree { display: flex; flex-direction: column; position: sticky; top: 0; max-height: 75vh; overflow: auto; }
  .tree button { text-align: left; padding: 3px 6px; }
  .dir { font-weight: 600; }
  .file { padding-left: 20px !important; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .file.on { background: var(--selected); }
  .path { margin: 0 0 6px; }
  .sections { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: 6px; }
  .sec { flex-direction: row; align-items: flex-start; gap: 10px; width: 100%; }
  .sec .n { min-width: 1.5em; text-align: right; padding-top: 1px; }
  .block { display: block; }
  .detail { position: sticky; top: 0; align-self: start; max-height: calc(100vh - 90px); overflow: auto; background: var(--surface); border: 1px solid var(--border); border-top: 4px solid var(--k); border-radius: var(--radius); padding: 12px 16px 16px; display: flex; flex-direction: column; gap: 8px; }
  .detail h2 { margin: 4px 0 0; font-size: 19px; }
  .head { gap: 4px; }
  .md { line-height: 1.55; }
  .meta { border-top: 1px solid var(--border); padding-top: 8px; }
  .link { color: var(--accent); padding: 0; }
  .danger { color: var(--bad); }
  @container (max-width: 860px) {
    .kn.with-detail { grid-template-columns: minmax(0, 1fr); }
    .kn.with-detail .main { display: none; }
    .detail { position: static; max-height: none; }
    .docs { grid-template-columns: minmax(0, 1fr); }
    .tree { position: static; max-height: 40vh; }
  }
</style>
