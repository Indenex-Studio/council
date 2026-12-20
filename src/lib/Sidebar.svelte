<script lang="ts">
  import { app } from "./state.svelte";
  import AccountStrip from "./AccountStrip.svelte";
  import { chat } from "./chat.svelte";
  import { projects, workerStatus, cloudListDetail } from "./projects.svelte";
  import { groupThreads } from "./threadGroups";
  import type { Thread } from "./api.svelte";

  const openProject = $derived(app.view.kind === "project" ? app.view.id : app.view.kind === "thread" ? app.view.projectId : null);
  const sec = $derived(app.view.kind === "project" ? app.view.section : app.view.kind === "thread" ? "thread" : null);

  // Load the open project's group chats.
  $effect(() => {
    if (openProject) void projects.loadGroupChats(openProject, true);
  });

  let indexQ = $state("");

  // Which thread groups are open (remembered on this computer).
  let open = $state<Record<string, boolean>>((() => { try { return JSON.parse(localStorage.getItem("council.threadGroups") ?? "{}"); } catch { return {}; } })());
  function toggle(k: string, was: boolean) {
    open[k] = !was;
    try { localStorage.setItem("council.threadGroups", JSON.stringify(open)); } catch { /* not kept */ }
  }
  function openChat(id: string | null) {
    app.view = { kind: "ask" };
    void chat.open(id);
  }
</script>

<nav class="sidebar" aria-label="Main">
  <div class="brand row">
    <span class="logo" aria-hidden="true"><span></span><span></span></span>
    <strong>Council</strong>
  </div>

  <button class="item" class:active={app.view.kind === "ask" && !chat.view} onclick={() => openChat(null)}>
    <span class="icon" aria-hidden="true">✦</span> Ask
  </button>
  <button class="item" class:active={app.view.kind === "index"} onclick={() => (app.view = { kind: "index" })}>
    <span class="icon" aria-hidden="true">☰</span> Index
  </button>
  <form class="isearch" onsubmit={(e) => { e.preventDefault(); app.view = { kind: "index", q: indexQ }; indexQ = ""; }}>
    <input type="search" bind:value={indexQ} placeholder="Find a question or topic…" aria-label="Search the index" />
  </form>
  {#if chat.recent.length}
    <div class="recent">
      {#each chat.recent.slice(0, 12) as c (c.id)}
        <button class="item sub" class:active={app.view.kind === "ask" && chat.view?.chat.id === c.id} onclick={() => openChat(c.id)} title={c.title}>
          <span class="icon small" aria-hidden="true">{c.kind === "group" ? "⁂" : "·"}</span>
          <span class="t">{c.title || "Untitled"}</span>
        </button>
      {/each}
    </div>
  {/if}

  <div class="section row">
    <span class="grow">Projects</span>
    <button class="ghost tiny" onclick={() => (app.view = { kind: "project_new" })} title="New project">+ New</button>
  </div>
  {#each projects.list as p (p.id)}
    <button class="item" class:active={openProject === p.id && sec === "chat"} onclick={() => (app.view = { kind: "project", id: p.id, section: "chat" })}>
      <span class="icon" aria-hidden="true">▣</span> <span class="t">{p.name}</span>
    </button>
    {#if openProject === p.id}
      <div class="recent">
        <button class="item sub" class:active={sec === "chat"} onclick={() => (app.view = { kind: "project", id: p.id, section: "chat" })}><span class="icon small">💬</span> Project chat</button>
        <div class="subhead row small muted"><span class="grow">Threads</span><button class="ghost tiny" onclick={() => (app.view = { kind: "project", id: p.id, section: "new_thread" })} title="New thread">+</button></div>
        {#snippet thr(t: Thread, inner: boolean, prefix = "")}
          {@const status = workerStatus(t, chat.now)}
          {@const codexCloud = t.cloud && t.backend === "codex"}
          {@const summary = `${t.title}: ${status?.label}` + (codexCloud ? " · " + cloudListDetail(t, chat.now) : "")}
          <button class="item sub thr" class:inner class:active={app.view.kind === "thread" && app.view.id === t.id} onclick={() => (app.view = { kind: "thread", id: t.id, projectId: p.id })} title={summary} aria-label={codexCloud ? summary : undefined}>
            <span class="dot {status?.dot}"></span><span class="t">{prefix && t.title.toLowerCase().startsWith(prefix.toLowerCase() + " ") ? t.title.slice(prefix.length + 1) : t.title}</span>
          </button>
        {/snippet}
        {#each [groupThreads(projects.threads[p.id] ?? [])] as tg}
        {#each tg.active as t (t.id)}{@render thr(t, false)}{/each}
        {#each tg.groups as g (g.key)}
          {@const k = p.id + "/" + g.key}
          {@const holdsOpen = app.view.kind === "thread" && g.threads.some((t) => app.view.kind === "thread" && t.id === app.view.id)}
          {@const isOpen = open[k] ?? holdsOpen}
          <button class="item sub grp" onclick={() => toggle(k, isOpen)} aria-expanded={isOpen} title="{g.threads.length} threads">
            <span class="chev">{isOpen ? "▾" : "▸"}</span><span class="t grow">{g.label}</span><span class="count small">{g.threads.length}</span>
          </button>
          {#if isOpen}{#each g.threads as t (t.id)}{@render thr(t, true, g.key.startsWith("p:") ? g.label : "")}{/each}{/if}
        {/each}
        {/each}
        {#each projects.groupChats[p.id] ?? [] as g (g.id)}
          <button class="item sub" class:active={app.view.kind === "project" && app.view.section === "group" && app.view.chat === g.id} onclick={() => (app.view = { kind: "project", id: p.id, section: "group", chat: g.id })} title={g.title}><span class="icon small">⁂</span> <span class="t">{g.title.replace(/^.*?: /, "") || "Group chat"}</span></button>
        {/each}
        {#if p.board}<button class="item sub" class:active={sec === "board"} onclick={() => (app.view = { kind: "project", id: p.id, section: "board" })}><span class="icon small">▦</span> Board</button>{/if}
        <button class="item sub" class:active={sec === "orchestration"} onclick={() => (app.view = { kind: "project", id: p.id, section: "orchestration" })}><span class="icon small">⎇</span> Orchestration</button>
        <button class="item sub" class:active={sec === "parking"} onclick={() => (app.view = { kind: "project", id: p.id, section: "parking" })}><span class="icon small">🅿</span> <span class="grow">Parking lot</span>{#if projects.parkedCount[p.id]}<span class="count small">{projects.parkedCount[p.id]}</span>{/if}</button>
        <button class="item sub" class:active={sec === "knowledge"} onclick={() => (app.view = { kind: "project", id: p.id, section: "knowledge" })}><span class="icon small">✦</span> Knowledge</button>
        <button class="item sub" class:active={sec === "visuals"} onclick={() => (app.view = { kind: "project", id: p.id, section: "visuals" })}><span class="icon small">🖼</span> Visuals</button>
        <button class="item sub" class:active={sec === "files"} onclick={() => (app.view = { kind: "project", id: p.id, section: "files" })}><span class="icon small">🗀</span> Files</button>
        <button class="item sub" class:active={sec === "artifacts"} onclick={() => (app.view = { kind: "project", id: p.id, section: "artifacts" })}><span class="icon small">◫</span> Artifacts</button>
        <button class="item sub" class:active={sec === "settings"} onclick={() => (app.view = { kind: "project", id: p.id, section: "settings" })}><span class="icon small">⚙</span> Settings</button>
      </div>
    {/if}
  {:else}
    <p class="empty small muted">No projects yet.</p>
  {/each}

  <div class="spacer"></div>

  <button class="item" class:active={app.view.kind === "artifacts"} onclick={() => (app.view = { kind: "artifacts" })}>
    <span class="icon" aria-hidden="true">◫</span> Artifacts
  </button>
  <button class="item" class:active={app.view.kind === "setup"} onclick={() => (app.view = { kind: "setup" })}>
    <span class="icon" aria-hidden="true">✓</span> Check setup
  </button>
  <button class="item" class:active={app.view.kind === "settings"} onclick={() => (app.view = { kind: "settings" })}>
    <span class="icon" aria-hidden="true">⚙</span> Settings
  </button>

  <AccountStrip />
</nav>

<style>
  .sidebar {
    background: var(--sidebar);
    border-right: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    padding: 12px 8px 8px;
    gap: 2px;
    min-width: 0;
    overflow: auto;
  }
  .brand { padding: 4px 8px 14px; font-size: 15px; }
  .logo { position: relative; width: 22px; height: 16px; }
  .logo span { position: absolute; top: 0; width: 16px; height: 16px; border-radius: 50%; }
  .logo span:first-child { left: 0; background: var(--claude); }
  .logo span:last-child { left: 7px; background: var(--codex); opacity: 0.85; }
  .item {
    display: flex;
    align-items: center;
    gap: 8px;
    border: none;
    background: transparent;
    text-align: left;
    padding: 6px 10px;
    border-radius: 6px;
    width: 100%;
  }
  .item.active { background: var(--selected); font-weight: 600; }
  .icon { width: 16px; text-align: center; color: var(--muted); }
  .recent { display: flex; flex-direction: column; gap: 1px; margin: 2px 0 4px; }
  .sub { font-size: 13px; padding: 4px 10px 4px 14px; }
  .thr { padding-left: 24px; gap: 7px; }
  .subhead { padding: 4px 10px 0 14px; }
  .grp { gap: 6px; }
  .grp .chev { width: 10px; font-size: 10px; opacity: 0.7; }
  .thr.inner { padding-left: 30px; }
  .t { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .section { padding: 14px 10px 4px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
  .tiny { padding: 0 6px; font-size: 12px; text-transform: none; letter-spacing: 0; }
  .empty { margin: 2px 10px; }
  .spacer { flex: 1; }
  .count { background: var(--hover); border-radius: 999px; padding: 0 6px; font-size: 11px; color: var(--muted); }
  .isearch { padding: 0 8px 6px 30px; }
  .isearch input { width: 100%; font-size: 12px; padding: 3px 8px; }
</style>
