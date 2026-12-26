<script lang="ts">
  import { app } from "./state.svelte";
  import AccountStrip from "./AccountStrip.svelte";
  import { chat } from "./chat.svelte";
  import { projects, workerStatus, cloudListDetail } from "./projects.svelte";
  import { groupThreads, titleIn } from "./threadGroups";
  import { isReviewer, reviewTitle } from "./reviewers";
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

  const project = $derived(projects.list.find(p => p.id === openProject));
  const projectId = $derived(project?.id);
  const groups = $derived(groupThreads(projects.listed(openProject ?? "")));
  const globalLinks = [["artifacts", "Artifacts"], ["setup", "Check setup"], ["settings", "Settings"]] as const;
  const shortcuts = [
    ["board", "▦", "Board"], ["orchestration", "⎇", "Orchestration"], ["parking", "P", "Parking lot"], ["knowledge", "✦", "Knowledge"],
    ["visuals", "▧", "Visuals"], ["files", "▱", "Files"], ["artifacts", "◫", "Artifacts"], ["settings", "⚙", "Settings"],
  ] as const;
  let switcher: HTMLDivElement;
  let threads = $state<HTMLDivElement>();
  let menu = $state<HTMLDivElement>();
  let panel = $state<"recent" | "groups" | null>(null);
  let trigger: HTMLButtonElement;
  function togglePanel(name: "recent" | "groups", button: HTMLButtonElement) {
    trigger = button;
    panel = panel === name ? null : name;
  }
  function dismiss(event: Event) {
    if (panel && event.target instanceof Node && !trigger.contains(event.target) && !menu?.contains(event.target)) panel = null;
  }

  $effect(() => {
    void app.view;
    panel = null;
  });
  $effect(() => {
    // Only on a project change, not each time a refresh replaces the list.
    if (projectId) switcher.querySelector(".active")?.scrollIntoView?.({ block: "nearest" });
  });
  // Opening a thread through the quick switcher can land below the visible rows.
  $effect(() => {
    if (app.view.kind === "thread") threads?.querySelector('[aria-current="page"]')?.scrollIntoView?.({ block: "nearest" });
  });
</script>

<svelte:window onpointerdown={dismiss} onfocusin={dismiss} onkeydown={(e) => {
  if (panel && e.key === "Escape") {
    panel = null;
    trigger.focus();
  }
}} />

<nav class="sidebar" aria-label="Main">
  <div class="brand row">
    <span class="logo" aria-hidden="true"></span>
    <strong>Council</strong>
  </div>
  <div class="bar">
    <button class:active={app.view.kind === "ask" && !chat.view} onclick={() => openChat(null)}>✦ Ask</button>
    <button class:active={app.view.kind === "index"} onclick={() => (app.view = { kind: "index" })}>☰ Index</button>
    <button class:active={app.view.kind === "ask" && !!chat.view} aria-expanded={panel === "recent"} onclick={e => togglePanel("recent", e.currentTarget)}>Recent ▾</button>
    {#if panel === "recent"}
      <div class="menu" bind:this={menu}>
        {#each chat.recent.slice(0, 12) as c (c.id)}
          <button class:active={app.view.kind === "ask" && chat.view?.chat.id === c.id} onclick={() => openChat(c.id)} title={c.title}>
            <span class="t">{c.kind === "group" ? "⁂ " : ""}{c.title || "Untitled"}</span>
          </button>
        {:else}<span class="small muted">No recent chats</span>{/each}
      </div>
    {/if}
  </div>
  <form onsubmit={(e) => { e.preventDefault(); app.view = { kind: "index", q: indexQ }; indexQ = ""; }}>
    <input type="search" bind:value={indexQ} placeholder="Find a question or topic…" aria-label="Search the index" />
  </form>

  <div class="heading row">
    <span class="grow">Projects</span>
    <button onclick={() => (app.view = { kind: "project_new" })} aria-label="New project">+ New</button>
  </div>
  <div class="switcher" bind:this={switcher}>
    {#each projects.list as p (p.id)}
      <button class="project" class:active={openProject === p.id} aria-current={openProject === p.id ? "true" : undefined}
        title={p.name} onclick={() => (app.view = { kind: "project", id: p.id, section: "chat" })}>
        <span class="initial" aria-hidden="true">{Array.from(p.name)[0]}</span>
        <span class="t grow">{p.name}</span>
        <span class="count" title="Threads">{projects.listed(p.id).length}</span>
        <span class="icon" aria-hidden="true">{openProject === p.id ? "✓" : ""}</span>
      </button>
    {:else}<span class="small muted">No projects yet.</span>{/each}
  </div>
  {#if project}
    {@const p = project}
    <button class="chat" class:active={sec === "chat"} onclick={() => (app.view = { kind: "project", id: p.id, section: "chat" })}>
      <span class="icon" aria-hidden="true">◫</span> Project chat
    </button>
    <div class="heading row">
      <span class="t">{p.name}</span><span class="grow">/ Threads</span>
      <button onclick={() => (app.view = { kind: "project", id: p.id, section: "new_thread" })} aria-label="New thread">+ New</button>
    </div>
    {#key p.id}
      <div class="threads" bind:this={threads}>
        {#snippet thr(t: Thread, inner: boolean, prefix = "")}
          {@const status = workerStatus(t, chat.now)}
          {@const codexCloud = t.cloud && t.backend === "codex"}
          {@const review = isReviewer(t)}
          {@const summary = `T${t.number} ${t.title}: ${status?.label}` + (codexCloud ? " · " + cloudListDetail(t, chat.now) : "")}
          <button class="thr" class:inner aria-current={app.view.kind === "thread" && app.view.id === t.id ? "page" : undefined} class:active={app.view.kind === "thread" && app.view.id === t.id} onclick={() => (app.view = { kind: "thread", id: t.id, projectId: p.id })} title={summary} aria-label={codexCloud ? summary : undefined}>
            <span class="dot {status?.dot}"></span><span class="num">T{t.number}</span><span class="t">{review ? reviewTitle(t.title) : titleIn(t.title, prefix)}</span>
            <span class="status {status?.dot}">{review ? "Review · " : ""}{status?.label ?? t.status}</span>
          </button>
        {/snippet}
        {#each groups.active as t (t.id)}{@render thr(t, false)}{/each}
        {#each groups.groups as g (g.key)}
          {@const k = p.id + "/" + g.key}
          {@const holdsOpen = app.view.kind === "thread" && g.threads.some((t) => app.view.kind === "thread" && t.id === app.view.id)}
          {@const isOpen = open[k] ?? holdsOpen}
          <button class="grp" onclick={() => toggle(k, isOpen)} aria-expanded={isOpen} title="{g.threads.length} threads">
            <span aria-hidden="true">{isOpen ? "▾" : "▸"}</span><span class="t grow">{g.label}</span><span class="count small">{g.threads.length}</span>
          </button>
          {#if isOpen}{#each g.threads as t (t.id)}{@render thr(t, true, g.key.startsWith("p:") ? g.label : "")}{/each}{/if}
        {/each}
        {#if !groups.active.length && !groups.groups.length}<span class="small muted">No threads yet.</span>{/if}
      </div>
    {/key}
    <div class="shortcuts">
      <button class:active={sec === "group"} aria-expanded={panel === "groups"} onclick={e => togglePanel("groups", e.currentTarget)}>
        <span class="icon" aria-hidden="true">⁂</span> Group chats
      </button>
      {#if panel === "groups"}
        <div class="menu" bind:this={menu}>
          {#each projects.groupChats[p.id] ?? [] as g (g.id)}
            <button class:active={app.view.kind === "project" && app.view.section === "group" && app.view.chat === g.id}
              onclick={() => (app.view = { kind: "project", id: p.id, section: "group", chat: g.id })} title={g.title}>
              <span class="t">{g.title.replace(/^.*?: /, "") || "Group chat"}</span>
            </button>
          {:else}<span class="small muted">No group chats</span>{/each}
        </div>
      {/if}
      {#each shortcuts as [section, icon, name]}
        {#if section !== "board" || p.board}
          <button class:active={sec === section} onclick={() => (app.view = { kind: "project", id: p.id, section })}>
            <span class="icon" aria-hidden="true">{icon}</span>{name}
            {#if section === "parking" && projects.parkedCount[p.id]}<span class="count">{projects.parkedCount[p.id]}</span>{/if}
          </button>
        {/if}
      {/each}
    </div>
  {:else}
    <div class="spacer"></div>
  {/if}
  <div class="bar footer">
    {#each globalLinks as [kind, label]}
      <button class:active={app.view.kind === kind} onclick={() => (app.view = { kind })}>{label}</button>
    {/each}
  </div>
  <AccountStrip />
</nav>

<style>
  .sidebar {
    background: var(--sidebar);
    border-right: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    padding: 8px;
    min-width: 0;
    min-height: 0;
    overflow: auto;
  }
  .sidebar > * { flex: none; }
  .sidebar :global(.strip) { display: grid; grid-template-columns: repeat(auto-fit, minmax(104px, 1fr)); max-height: 66px; overflow: auto; margin-top: 4px; }
  .sidebar :global(.acct) { padding: 3px; gap: 3px; font-size: 12px; }
  .sidebar :global(.pct) { margin: 0; }
  .brand { padding: 4px 8px 8px; font-size: 15px; }
  .logo { width: 23px; height: 16px; background: radial-gradient(circle at 15px, var(--codex) 7.5px, transparent 8px), radial-gradient(circle at 8px, var(--claude) 7.5px, transparent 8px); }
  button {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    min-height: 25px;
    border: none;
    background: transparent;
    text-align: left;
    padding: 2px 6px;
    font-size: 13px;
  }
  button:focus-visible { outline-offset: -2px; }
  button.active, button.active:hover { background: var(--selected); font-weight: 600; }
  .bar { display: flex; justify-content: space-between; position: relative; }
  .footer, .shortcuts { border-top: 1px solid var(--border); padding-top: 5px; }
  .footer button { font-size: 12px; padding-inline: 4px; }
  input { background: var(--surface); border: 1px solid var(--border); border-radius: 6px; width: 100%; font-size: 12px; padding: 4px 8px; margin-block: 5px; }
  .heading { font-size: 11px; text-transform: uppercase; color: var(--muted); font-weight: 600; padding: 3px 0 3px 6px; gap: 5px; }
  .heading .t { color: var(--text); }
  .heading .grow { flex: 1 0 auto; }
  .heading button { color: var(--accent); font-size: 12px; flex: none; }
  .switcher, .threads, .menu { overflow-y: auto; scrollbar-width: thin; overscroll-behavior: contain; }
  .switcher { max-height: clamp(68px, 16vh, 170px); }
  /* Keep the switcher accessible when even the fixed controls exceed the window. */
  @media (max-height: 620px) {
    .brand { display: none; }
    .switcher { position: sticky; top: 0; background: var(--sidebar); max-height: 68px; z-index: 1; }
  }
  .project { width: 100%; height: 30px; margin-bottom: 4px; border: 1px solid var(--border); background: var(--surface); }
  .project:nth-child(even) { --accent: var(--codex); }
  .project.active { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 20%, var(--sidebar)); }
  .initial { display: grid; place-items: center; background: color-mix(in srgb, var(--accent) 28%, var(--sidebar)); color: var(--text); width: 20px; border-radius: 5px; font-weight: 700; }
  .icon { width: 15px; text-align: center; flex: none; color: var(--muted); }
  .active .icon { color: var(--accent); }
  .chat { margin-top: 5px; font-weight: 600; }
  .sidebar .threads, .sidebar .spacer { flex: 1; }
  .threads { min-height: 75px; }
  .threads button, .menu button { width: 100%; }
  .threads button.active { box-shadow: inset 3px 0 var(--accent); }
  .thr.inner { padding-left: 18px; }
  /* The title gets the full width and a second line, so long names stay tellable apart; the state goes below. */
  .thr { display: grid; grid-template-columns: auto auto minmax(0, 1fr); align-items: baseline; gap: 0 6px; padding-block: 4px; }
  .thr .dot { align-self: start; margin-top: 7px; }
  .thr .num { color: var(--muted); font-size: 12px; font-variant-numeric: tabular-nums; }
  .thr .t { white-space: normal; overflow-wrap: anywhere; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; line-height: 1.3; }
  .thr .status { grid-column: 2 / -1; max-width: none; text-align: left; }
  .dot { width: 6px; height: 6px; }
  .status, .count { font-size: 11px; color: var(--muted); flex: none; }
  .status { max-width: 50%; overflow-wrap: anywhere; text-align: right; font-weight: 500; }
  .status.warn { color: color-mix(in srgb, var(--warn) 68%, var(--text)); }
  .status.bad { color: color-mix(in srgb, var(--bad) 68%, var(--text)); }
  .status.work { color: color-mix(in srgb, var(--accent) 68%, var(--text)); }
  .status.ok { color: color-mix(in srgb, var(--ok) 68%, var(--text)); }
  .t { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .shortcuts { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); position: relative; padding-bottom: 5px; }
  .shortcuts > button { padding-inline: 3px; gap: 4px; font-size: 12px; overflow-wrap: anywhere; }
  @media (max-width: 270px) {
    .shortcuts .icon { display: none; }
    .bar button { font-size: 11px; padding-inline: 2px; }
  }
  .menu { position: absolute; inset: 100% 0 auto; z-index: 2; max-height: 40vh; padding: 5px; background: var(--surface); border: 1px solid var(--border); border-radius: 6px; box-shadow: 0 6px 20px #0003; }
  .shortcuts .menu { top: auto; bottom: 100%; }
</style>
