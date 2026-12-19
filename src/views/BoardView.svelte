<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  import { app } from "../lib/state.svelte";
  import { projects, statusInfo } from "../lib/projects.svelte";
  import { api, type Board, type Card, type Project } from "../lib/api.svelte";
  import { boardSelection, projectIssue } from "../lib/boardSelection";
  import IssuePanel from "./IssuePanel.svelte";

  let { project }: { project: Project } = $props();
  let board = $state<Board | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let loading = $state(false);
  let mode = $state<"board" | "table">("board");
  let filter = $state("");
  let open = $state<Card | null>(null);
  let dragging = $state<string | null>(null);
  let over = $state<string | null>(null);
  let sortKey = $state<"number" | "title" | "status" | "updated_at">("updated_at");
  let creating = $state(false);
  let newTitle = $state("");
  let newBody = $state("");
  let newStatus = $state("");
  // The issue panel needs the room the side pane would take.
  $effect(() => {
    if (open) app.rightOpen = false;
  });

  const selection = boardSelection();
  async function load(refresh: boolean) {
    const current = selection.capture();
    loading = true;
    err = null;
    try {
      const result = await api.boardGet(project.id, refresh);
      if (!current()) return;
      board = result;
      if (open) open = board.cards.find((c) => c.id === open!.id) ?? null;
    } catch (e) {
      if (!current()) return;
      err = String(e);
    } finally {
      if (current()) loading = false;
    }
  }
  // Instant from the cache, then fresh from GitHub; refresh every 2 minutes while open.
  $effect(() => {
    void project.id;
    void project.board;
    void project.github_repo;
    selection.reset();
    const current = selection.capture();
    board = open = null;
    dragging = over = null;
    void load(false).then(() => {
      if (current()) void load(true);
    });
    const h = setInterval(() => load(true), 120_000);
    return () => { selection.reset(); clearInterval(h); };
  });

  const threadsByIssue = $derived(new Map((projects.threads[project.id] ?? []).filter((t) => t.issue).map((t) => [t.issue!, t])));
  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const cards = (board?.cards ?? []).filter((c) => !q || c.title.toLowerCase().includes(q) || `#${c.number}`.includes(q) || c.labels.some((l) => l.toLowerCase().includes(q)) || c.assignees.some((a) => a.toLowerCase().includes(q)));
    return cards;
  });
  const columns = $derived([...(board?.columns ?? []).map((c) => c.name), ...(shown.some((c) => !c.status) ? ["No status"] : [])]);
  const sorted = $derived(
    [...shown].sort((a, b) => {
      const k = sortKey;
      if (k === "number") return (a.number ?? 0) - (b.number ?? 0);
      if (k === "updated_at") return b.updated_at.localeCompare(a.updated_at);
      return String(a[k] ?? "").localeCompare(String(b[k] ?? ""));
    }),
  );

  async function drop(col: string) {
    const id = dragging;
    dragging = over = null;
    if (!id || !board || col === "No status") return;
    const card = board.cards.find((c) => c.id === id);
    if (!card || card.status === col) return;
    card.status = col; // optimistic
    await move(id, col);
  }
  async function move(id: string, col: string) {
    const current = selection.capture();
    try {
      await selection.update(() => api.boardSetStatus(project.id, id, col), (result) => {
        board = result;
        if (open) open = result.cards.find((c) => c.id === open?.id) ?? null;
      });
    } catch (e) {
      if (!current()) return;
      err = String(e);
      await load(true);
    }
  }
  async function create() {
    const current = selection.capture();
    err = null;
    try {
      await api.githubIssueCreate(project.id, newTitle, newBody, newStatus || null);
      if (!current()) return;
      creating = false;
      newTitle = newBody = newStatus = "";
      await load(true);
    } catch (e) {
      if (!current()) return;
      err = String(e);
    }
  }
  const ago = (t: number) => {
    const m = Math.round((Date.now() - t) / 60000);
    return m < 1 ? "just now" : m < 60 ? `${m} min ago` : `${Math.round(m / 60)} h ago`;
  };
</script>

<div class="wrap" class:split={!!open}>
  <div class="main">
    <div class="row top">
      <div class="grow">
        <h1 class="title">{board?.title ?? "Board"}</h1>
        <div class="small muted">
          {#if board}{board.cards.length} items · updated {ago(board.fetched_at)}{/if}
          {#if loading} · refreshing…{/if}
        </div>
      </div>
      <input type="text" class="filter" placeholder="Filter: title, #, label, person" bind:value={filter} aria-label="Filter" />
      <div class="seg">
        <button class:on={mode === "board"} onclick={() => (mode = "board")}>Board</button>
        <button class:on={mode === "table"} onclick={() => (mode = "table")}>Table</button>
      </div>
      <button onclick={() => (creating = !creating)}>New issue</button>
      <button class="ghost" onclick={() => load(true)} disabled={loading} title="Refresh from GitHub">↻</button>
      {#if board?.url}<button class="ghost" onclick={() => api.openGithub(board!.url)} title="Open on GitHub">↗</button>{/if}
    </div>
    {#if creating}
      <div class="card newissue">
        <input type="text" placeholder="Title" bind:value={newTitle} aria-label="Issue title" />
        <textarea rows="3" placeholder="Description" bind:value={newBody} aria-label="Issue description"></textarea>
        <div class="row">
          <select bind:value={newStatus} aria-label="Column"><option value="">No column</option>{#each board?.columns ?? [] as c (c.id)}<option value={c.name}>{c.name}</option>{/each}</select>
          <span class="grow small muted">Created in {project.github_repo} and added to this board.</span>
          <button class="primary" disabled={!newTitle.trim()} onclick={create}>Create issue</button>
        </div>
      </div>
    {/if}
    {#if err}<div class="error-box small">{err}</div>{/if}

    {#if mode === "board"}
      <div class="cols">
        {#each columns as col (col)}
          {@const cards = shown.filter((c) => (c.status ?? "No status") === col)}
          <!-- svelte-ignore a11y_no_static_element_interactions -->
          <div class="col" class:over={over === col} ondragover={(e) => { e.preventDefault(); over = col; }} ondragleave={() => (over = null)} ondrop={() => drop(col)}>
            <div class="colhead row"><strong class="grow">{col}</strong><span class="small muted">{cards.length}</span></div>
            <div class="cards">
              {#each cards as c (c.id)}
                {@const th = c.number && projectIssue(c, project.github_repo) ? threadsByIssue.get(c.number) : undefined}
                <button class="cardbtn" class:sel={open?.id === c.id} draggable="true" ondragstart={() => (dragging = c.id)} onclick={() => (open = c)}>
                  <div class="small muted row"><span>{c.kind === "pull_request" ? "PR" : c.kind === "draft" ? "Draft" : "#"}{c.number ?? ""}</span><span class="grow"></span>{#if th}<span class="dot {statusInfo[th.status]?.dot}" title="Council: {statusInfo[th.status]?.label}"></span>{/if}</div>
                  <div class="ctitle">{c.title}</div>
                  {#if c.labels.length || c.assignees.length}
                    <div class="meta small">{#each c.labels.slice(0, 3) as l (l)}<span class="chip">{l}</span>{/each}{#if c.assignees.length}<span class="muted">@{c.assignees.join(" @")}</span>{/if}</div>
                  {/if}
                </button>
              {/each}
            </div>
          </div>
        {/each}
      </div>
    {:else}
      <div class="tablewrap">
        <table>
          <thead>
            <tr>
              <th><button class="ghost" onclick={() => (sortKey = "number")}>#</button></th>
              <th><button class="ghost" onclick={() => (sortKey = "title")}>Title</button></th>
              <th><button class="ghost" onclick={() => (sortKey = "status")}>Status</button></th>
              <th>Labels</th><th>Assignees</th>
              <th><button class="ghost" onclick={() => (sortKey = "updated_at")}>Updated</button></th>
            </tr>
          </thead>
          <tbody>
            {#each sorted as c (c.id)}
              <tr class:sel={open?.id === c.id} onclick={() => (open = c)}>
                <td class="muted">{c.number ?? ""}</td><td>{c.title}</td><td>{c.status ?? ""}</td>
                <td class="small">{c.labels.join(", ")}</td><td class="small">{c.assignees.join(", ")}</td><td class="small muted">{c.updated_at.slice(0, 10)}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </div>
  {#if open}
    <div class="side">
      {#key open.id}
        <IssuePanel {project} card={open} {board} onclose={() => (open = null)} onmove={move} onchanged={() => load(true)} />
      {/key}
    </div>
  {/if}
</div>

<style>
  .wrap { height: 100%; display: grid; grid-template-columns: 1fr; }
  .wrap.split { grid-template-columns: minmax(0, 1fr) 420px; }
  .main { display: flex; flex-direction: column; gap: 8px; padding: 16px 20px; min-width: 0; min-height: 0; }
  .side { border-left: 1px solid var(--border); background: var(--surface); min-height: 0; }
  .top { gap: 6px; padding-right: 30px; flex-wrap: wrap; }
  .title { font-size: 18px; margin: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .filter { width: 220px; }
  .seg { display: flex; }
  .seg button { border-radius: 0; }
  .seg button:first-child { border-radius: 6px 0 0 6px; }
  .seg button:last-child { border-radius: 0 6px 6px 0; border-left: none; }
  .seg .on { background: var(--selected); font-weight: 600; }
  .newissue { display: flex; flex-direction: column; gap: 6px; }
  .newissue select { width: auto; }
  .cols { flex: 1; display: grid; grid-auto-flow: column; grid-auto-columns: minmax(240px, 1fr); gap: 10px; overflow: auto; min-height: 0; }
  .col { background: var(--hover); border-radius: 8px; display: flex; flex-direction: column; min-height: 0; }
  .col.over { outline: 2px dashed var(--accent); }
  .colhead { padding: 8px 10px; }
  .cards { overflow: auto; display: flex; flex-direction: column; gap: 6px; padding: 0 8px 8px; }
  .cardbtn { text-align: left; display: flex; flex-direction: column; gap: 3px; padding: 7px 9px; background: var(--surface); }
  .cardbtn.sel { border-color: var(--accent); }
  .ctitle { font-size: 13.5px; }
  .meta { display: flex; flex-wrap: wrap; gap: 4px; align-items: center; }
  .chip { border: 1px solid var(--border); border-radius: 999px; padding: 0 6px; font-size: 11px; }
  .tablewrap { overflow: auto; flex: 1; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; }
  th { text-align: left; position: sticky; top: 0; background: var(--bg); border-bottom: 1px solid var(--border); }
  th button { padding: 4px 6px; font-weight: 600; }
  td { padding: 5px 6px; border-bottom: 1px solid var(--border); cursor: pointer; }
  tr.sel td, tr:hover td { background: var(--hover); }
</style>
