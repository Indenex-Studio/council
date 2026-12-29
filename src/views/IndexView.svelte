<script lang="ts">
  import { ask } from "../lib/ask";
  import { autoClear } from "../lib/flash.svelte";
  // The index: one line per question or topic in every conversation, with a category and tags.
  // Search it, filter by category, tag or project, and click a line to jump to that message.
  import { onMount, untrack } from "svelte";
  import { app } from "../lib/state.svelte";
  import { chat } from "../lib/chat.svelte";
  import { chatPlace, jumpTo, projectPlace, threadPlace, viewOf } from "../lib/ui131/continuity";
  import { projects } from "../lib/projects.svelte";
  import { api, onEvent, type IndexData, type IndexTopic } from "../lib/api.svelte";

  let { q: initial = "" }: { q?: string } = $props();
  let q = $state(untrack(() => initial)); // The view is keyed on the query, so the first value is all it needs.
  let category = $state<string | null>(null);
  let tag = $state<string | null>(null);
  let project = $state<string>("");
  let data = $state<IndexData | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let busy = $state(false);
  let backfillMsg = $state<string | null>(null);
  let editing = $state<string | null>(null);
  let draft = $state({ title: "", category: "", tags: "" });
  let showTags = $state(false);
  let box: HTMLInputElement | undefined = $state();
  let timer: ReturnType<typeof setTimeout> | undefined;

  async function load() {
    try {
      data = await api.indexList({ q, category, tag, project_id: project || null });
    } catch (e) {
      err = String(e);
    }
  }
  $effect(() => {
    void category;
    void tag;
    void project;
    void load();
  });
  function onInput() {
    clearTimeout(timer);
    timer = setTimeout(load, 120);
  }

  onMount(() => {
    box?.focus();
    let off: (() => void) | undefined;
    void onEvent("index-changed", () => void load()).then((f) => (off = f));
    return () => off?.();
  });

  // Group by day: Today, Yesterday, then dates.
  const groups = $derived.by(() => {
    const out: { day: string; items: IndexTopic[] }[] = [];
    const today = new Date().toDateString();
    const yday = new Date(Date.now() - 86_400_000).toDateString();
    for (const t of data?.items ?? []) {
      const d = new Date(t.created_at);
      const k = d.toDateString();
      const day = k === today ? "Today" : k === yday ? "Yesterday" : d.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric", year: d.getFullYear() === new Date().getFullYear() ? undefined : "numeric" });
      if (out.at(-1)?.day !== day) out.push({ day, items: [] });
      out.at(-1)!.items.push(t);
    }
    return out;
  });

  /** A steady colour per category. */
  function hue(s: string) {
    let h = 0;
    for (const c of s) h = (h * 31 + c.charCodeAt(0)) % 360;
    return h;
  }

  function open(t: IndexTopic) {
    const place = t.open_as === "thread" ? threadPlace(t.source_id, t.project_id!)
      : t.open_as === "project_chat" ? projectPlace(t.project_id!)
      : t.open_as === "group" || t.open_as === "ask" ? chatPlace(t.source_id, t.project_id) : null;
    if (!place) return;
    if (t.item_id) jumpTo(place, t.item_id);
    if (t.open_as === "ask") {
      app.view = { kind: "ask" };
      void chat.open(t.source_id);
    } else app.view = viewOf(place);
  }

  function startEdit(t: IndexTopic) {
    editing = t.id;
    draft = { title: t.title, category: t.category, tags: t.tags.join(", ") };
  }
  async function saveEdit(t: IndexTopic) {
    try {
      await api.indexUpdate(t.id, draft.title, draft.category, draft.tags.split(",").map((x) => x.trim()).filter(Boolean));
      editing = null;
      await load();
    } catch (e) {
      err = String(e);
    }
  }
  async function remove(t: IndexTopic) {
    const { id } = t;
    if (!await ask(`Remove “${t.title}” from the index?`, { ok: "Remove", detail: "The conversation itself stays.", danger: true })) return;
    try {
      await api.indexDelete(id);
      await load();
    } catch (e) {
      err = String(e);
    }
  }
  async function backfill() {
    const n = Math.min(data?.unindexed ?? 0, 30);
    if (!await ask(`Index your ${n} most recent conversations that aren't indexed yet?`, { ok: "Index", detail: "Each is one short model call on its account." })) return;
    busy = true;
    backfillMsg = null;
    try {
      const added = await api.indexBackfill(30);
      backfillMsg = `Added ${added} topic${added === 1 ? "" : "s"}.`;
      await load();
    } catch (e) {
      err = String(e);
    } finally {
      busy = false;
    }
  }
  const ago = (ms: number) => new Date(ms).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
</script>

<div class="page wide ix">
  <div class="row top">
    <h1>Index</h1>
    <input class="grow search" type="search" bind:this={box} bind:value={q} oninput={onInput} placeholder="Search questions and topics…" aria-label="Search the index" />
    <select bind:value={project} aria-label="Project">
      <option value="">All conversations</option>
      {#each projects.list as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
    </select>
  </div>

  {#if err}<div class="error-box small">{err} <button class="ghost" onclick={() => (err = null)}>Dismiss</button></div>{/if}

  {#if data}
    <div class="row wrap chips">
      <button class="chip" class:on={!category} onclick={() => (category = null)}>All</button>
      {#each data.categories as [c, n] (c)}
        <button class="chip" class:on={category === c} style="--h: {hue(c)}" onclick={() => (category = category === c ? null : c)}><span class="sw"></span>{c} <span class="muted">{n}</span></button>
      {/each}
      {#if data.tags.length}<button class="ghost small" onclick={() => (showTags = !showTags)}>{showTags ? "Hide tags" : "Tags"}</button>{/if}
    </div>
    {#if showTags || tag}
      <div class="row wrap tags">
        {#each data.tags as [t, n] (t)}<button class="tag" class:on={tag === t} onclick={() => (tag = tag === t ? null : t)}>#{t} <span class="muted">{n}</span></button>{/each}
      </div>
    {/if}

    {#if data.unindexed > 0 && !q && !category && !tag}
      <div class="small muted row">
        <span class="grow">{data.unindexed} older conversation{data.unindexed === 1 ? " isn't" : "s aren't"} indexed yet. New ones are indexed automatically.</span>
        {#if backfillMsg}<span>{backfillMsg}</span>{/if}
        <button class="ghost small" onclick={backfill} disabled={busy}>{busy ? "Indexing…" : "Index older conversations"}</button>
      </div>
    {/if}

    {#if !data.items.length}
      <p class="muted">{q || category || tag ? "Nothing matches." : "Nothing indexed yet. Ask something, or press “Index older conversations”."}</p>
    {/if}

    {#each groups as g (g.day)}
      <h3 class="day small muted">{g.day}</h3>
      <ul class="list">
        {#each g.items as t (t.id)}
          <li class="rowi" style="--h: {hue(t.category)}">
            {#if editing === t.id}
              <div class="edit">
                <input type="text" bind:value={draft.title} aria-label="Summary" />
                <div class="row"><input type="text" bind:value={draft.category} aria-label="Category" class="cat" /><input class="grow" type="text" bind:value={draft.tags} placeholder="tags, comma separated" aria-label="Tags" /><button class="ghost" onclick={() => (editing = null)}>Cancel</button><button class="primary" onclick={() => saveEdit(t)}>Save</button></div>
              </div>
            {:else}
              <button class="ghost line" onclick={() => open(t)} disabled={t.open_as === "none"} title="Open this conversation at that message">
                <span class="cat-pill">{t.category}</span>
                <span class="title">{t.title}</span>
                <span class="where small muted">{t.project_name ? `${t.project_name} · ` : ""}{t.source_label} · {ago(t.created_at)}</span>
              </button>
              <div class="side row small">
                {#each t.tags.slice(0, 3) as x (x)}<button class="tag" onclick={() => (tag = x)}>#{x}</button>{/each}
                <button class="ghost icon" onclick={() => startEdit(t)} title="Edit" aria-label="Edit">✎</button>
                <button class="ghost icon" onclick={() => remove(t)} title="Remove from the index" aria-label="Remove">×</button>
              </div>
            {/if}
          </li>
        {/each}
      </ul>
    {/each}
  {/if}
</div>

<style>
  .ix { max-width: 1000px; display: flex; flex-direction: column; gap: 8px; }
  .top { gap: 10px; padding-right: 36px; flex-wrap: wrap; }
  .top h1 { margin: 0; }
  .search { min-width: 200px; font-size: 14px; }
  .top select { width: auto; }
  .wrap { flex-wrap: wrap; }
  .chips { gap: 6px; }
  .chip { border: 1px solid var(--border); border-radius: 999px; padding: 2px 10px; background: transparent; font-size: 12.5px; display: inline-flex; gap: 5px; align-items: center; }
  .chip.on { background: var(--selected); border-color: hsl(var(--h, 210) 55% 50%); }
  .sw { width: 8px; height: 8px; border-radius: 50%; background: hsl(var(--h) 55% 50%); }
  .tags { gap: 4px; }
  .tag { font-size: 11.5px; border: 0; border-radius: 4px; padding: 0 6px; background: var(--hover); color: var(--muted); }
  .tag.on { background: var(--selected); color: inherit; }
  .day { margin: 12px 0 2px; text-transform: uppercase; letter-spacing: 0.05em; font-weight: 600; }
  .list { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
  .rowi { display: flex; align-items: center; gap: 8px; border-left: 3px solid hsl(var(--h) 55% 50%); padding: 0 4px 0 0; border-radius: 3px; }
  .rowi:hover { background: var(--hover); }
  .line { flex: 1; min-width: 0; display: grid; grid-template-columns: auto minmax(0, 1fr); grid-template-areas: "cat title" ". where"; column-gap: 8px; text-align: left; padding: 5px 8px; border-radius: 0; }
  .cat-pill { grid-area: cat; font-size: 10.5px; text-transform: uppercase; letter-spacing: 0.04em; font-weight: 600; color: hsl(var(--h) 50% 45%); padding-top: 2px; min-width: 70px; }
  .title { grid-area: title; overflow: hidden; display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; line-height: 1.35; }
  .where { grid-area: where; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .side { gap: 4px; flex: none; }
  .icon { padding: 0 5px; opacity: 0; }
  .rowi:hover .icon, .icon:focus-visible { opacity: 1; }
  .edit { flex: 1; display: flex; flex-direction: column; gap: 6px; padding: 6px; }
  .cat { width: 9rem; }
  @media (hover: none) { .icon { opacity: 0.7; } }
  @media (max-width: 700px) { .side .tag { display: none; } }
</style>
