<script lang="ts">
  import { app } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import { projects, workerStatus, cloudListDetail } from "./projects.svelte";
  import { groupThreads, titleIn } from "./threadGroups";
  import { isReviewer, reviewTitle } from "./reviewers";
  import type { Thread } from "./api.svelte";
  import { openLayer } from "./layers";

  const openProject = $derived(app.view.kind === "project" ? app.view.id : app.view.kind === "thread" ? app.view.projectId : null);
  const sec = $derived(app.view.kind === "project" ? app.view.section : app.view.kind === "thread" ? "thread" : null);

  // Load the open project's group chats.
  $effect(() => {
    if (openProject) void projects.loadGroupChats(openProject, true);
  });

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
  const groups = $derived(groupThreads(projects.listed(openProject ?? "")));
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
    if (panel) return openLayer({ close: () => (panel = null), opener: trigger });
  });
  // Opening a thread through the quick switcher can land below the visible rows.
  $effect(() => {
    if (app.view.kind === "thread") threads?.querySelector('[aria-current="page"]')?.scrollIntoView?.({ block: "nearest" });
  });
</script>

<svelte:window onpointerdown={dismiss} onfocusin={dismiss} />

<nav class="sidebar" aria-label="Main">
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
  {#if project}
    {@const p = project}
    <button class="chat" class:active={sec === "chat"} onclick={() => (app.view = { kind: "project", id: p.id, section: "chat" })}>
      <span class="icon" aria-hidden="true">◫</span> Project chat
    </button>
    <div class="heading row">
      <span class="t grow">{p.name}</span>
      <button class="gear" class:active={sec === "settings"} onclick={() => (app.view = { kind: "project", id: p.id, section: "settings" })} aria-label="Project settings" title="Project settings">⚙</button>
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
            <span class="status {status?.dot}" class:quiet={!["warn", "bad"].includes(status?.dot ?? "")}>{review ? "Review · " : ""}{status?.label ?? t.status}</span>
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
        <button class="grp" aria-expanded={panel === "groups"} onclick={e => togglePanel("groups", e.currentTarget)}>
          <span aria-hidden="true">{panel === "groups" ? "▾" : "▸"}</span><span class="t grow">Group chats</span><span class="count small">{(projects.groupChats[p.id] ?? []).length || ""}</span>
        </button>
        {#if panel === "groups"}
          <div bind:this={menu}>
            {#each projects.groupChats[p.id] ?? [] as g (g.id)}
              <button class="inner" class:active={app.view.kind === "project" && app.view.section === "group" && app.view.chat === g.id}
                onclick={() => (app.view = { kind: "project", id: p.id, section: "group", chat: g.id })} title={g.title}>
                <span class="t">{g.title.replace(/^.*?: /, "") || "Group chat"}</span>
              </button>
            {:else}<span class="small muted inner">No group chats</span>{/each}
          </div>
        {/if}
        {#if !groups.active.length && !groups.groups.length}<span class="small muted">No threads yet.</span>{/if}
      </div>
    {/key}
  {:else}
    <div class="spacer"></div>
  {/if}
</nav>

<style>
  .sidebar {
    background: var(--sidebar);
    border-right: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    padding: 14px 10px;
    min-width: 0;
    min-height: 0;
    overflow: auto;
  }
  .sidebar > * { flex: none; }
  button {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    min-height: 32px;
    border: none;
    background: transparent;
    text-align: left;
    padding: 2px 6px;
    font-size: 13px;
  }
  button:focus-visible { outline-offset: -2px; }
  button.active, button.active:hover { background: var(--selected); font-weight: 600; }
  .bar { display: flex; justify-content: space-between; position: relative; }
  .heading { font-size: 11px; text-transform: uppercase; color: var(--muted); font-weight: 600; padding: 3px 0 3px 6px; gap: 5px; }
  .heading .t { color: var(--text); }
  .heading .grow { flex: 1; }
  .heading .gear { color: var(--muted); font-size: 14px; }
  .heading button { color: var(--accent); font-size: 12px; flex: none; }
  .threads, .menu { overflow-y: auto; scrollbar-width: thin; overscroll-behavior: contain; }
  .icon { width: 15px; text-align: center; flex: none; color: var(--muted); }
  .active .icon { color: var(--accent); }
  .chat { margin-top: 5px; font-weight: 600; }
  .sidebar .threads, .sidebar .spacer { flex: 1; }
  .threads { min-height: 75px; }
  .threads button, .menu button { width: 100%; }
  .threads button.active { box-shadow: inset 3px 0 var(--accent); }
  .thr.inner, .inner { padding-left: 18px; }
  /* The title gets the full width and a second line, so long names stay tellable apart. The dot shows the state;
     only one that needs a look is also written out below. The others are there for screen readers and the tooltip. */
  /* Positioned, so that its hidden state text scrolls with the list and adds no height to the rail. */
  .thr { position: relative; display: grid; grid-template-columns: auto auto minmax(0, 1fr); align-items: baseline; gap: 0 6px; padding-block: 5px; }
  .status.quiet { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); white-space: nowrap; }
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
  .menu { position: absolute; inset: 100% 0 auto; z-index: 2; max-height: 40vh; padding: 5px; background: var(--surface); border: 1px solid var(--border); border-radius: 6px; box-shadow: 0 6px 20px #0003; }
</style>
