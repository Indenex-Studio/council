<script lang="ts">
  import { untrack } from "svelte";
  import { app } from "./state.svelte";
  import { chat } from "./chat.svelte";
  import { projects, workerStatus, cloudListDetail } from "./projects.svelte";
  import { isReviewer, reviewTitle } from "./reviewers";
  import { byPart, plannedOn, SECTIONS, type Feature } from "./features";
  import { features, openBoard, openFeature, openPart, planShown, sayOf } from "./features.svelte";
  import { openLayer } from "./layers";
  import { assistant } from "./assistant.svelte";

  const openProject = $derived(app.view.kind === "project" ? app.view.id : app.view.kind === "thread" ? app.view.projectId : null);
  const sec = $derived(app.view.kind === "project" ? app.view.section : app.view.kind === "thread" ? "thread" : null);

  // Load the open project's group chats.
  $effect(() => {
    if (openProject) void projects.loadGroupChats(openProject, true);
  });

  // Which sections are open (remembered on this computer).
  let open = $state<Record<string, boolean>>((() => { try { return JSON.parse(localStorage.getItem("council.sections") ?? "{}"); } catch { return {}; } })());
  function toggle(k: string, was: boolean) {
    open[k] = !was;
    try { localStorage.setItem("council.sections", JSON.stringify(open)); } catch { /* not kept */ }
  }
  function openChat(id: string | null) {
    app.view = { kind: "ask" };
    void chat.open(id);
  }

  const project = $derived(projects.list.find(p => p.id === openProject));
  const sections = $derived(SECTIONS.map(s => ({ ...s, list: features.list.filter(f => f.section === s.id) })).filter(s => s.list.length));
  const current = $derived(app.view.kind === "thread" ? features.of(app.view.id) : undefined);
  const planned = $derived(plannedOn(features.plan, features.list));
  // The board and the deliverables change with the workers. No timer asks for them.
  const changes = $derived(openProject && [project?.board, ...projects.listed(openProject).map(t => [t.id, t.status, t.issue, t.pr_url].join())].join());
  $effect(() => {
    void changes;
    void projects.workersStale;
    const id = openProject;
    untrack(() => features.show(id));
  });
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
  <button class="assistant" class:active={app.view.kind === "assistant"} aria-current={app.view.kind === "assistant" ? "page" : undefined}
    title="Ask about any project, also while its coordinator is busy" onclick={() => (app.view = { kind: "assistant" })}>
    <span class="icon" aria-hidden="true">◈</span> Assistant{#if assistant.waiting} <span class="dot warn" title="It waits for your answer"></span>{/if}
  </button>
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
        {#snippet row(f: Feature)}
          {@const say = sayOf(f)}
          {@const status = f.lead ? workerStatus(f.lead, chat.now) : null}
          {@const on = current?.id === f.id}
          {@const codexCloud = !!f.lead?.cloud && f.lead.backend === "codex"}
          {@const summary = (f.lead ? `T${f.lead.number} ` : "") + `${f.title}: ${f.lead && !f.card ? status?.label ?? f.lead.status : say}` + (codexCloud ? " · " + cloudListDetail(f.lead!, chat.now) : "")}
          <button class="thr {f.section}" class:active={on} aria-current={on ? "page" : undefined} onclick={() => openFeature(p.id, f)}
            title={summary} aria-label={codexCloud ? summary : undefined}>
            {#if !f.card && f.lead}<span class="num">T{f.lead.number}</span>{/if}<span class="t">{f.lead && !f.card && isReviewer(f.lead) ? reviewTitle(f.title) : f.title}</span>
            <span class="status {f.section === "needs" && status?.dot === "bad" ? "bad" : ""}">{say}</span>
          </button>
        {/snippet}
        {#each sections as s (s.id)}
          {@const k = p.id + "/" + s.id}
          {@const isOpen = open[k] ?? (s.open || s.list.some(f => f.id === current?.id))}
          <button class="grp {s.id}" onclick={() => toggle(k, isOpen)} aria-expanded={isOpen}>
            <span aria-hidden="true">{isOpen ? "▾" : "▸"}</span><span class="t grow">{s.name}</span><span class="count small">{s.list.length}</span>
          </button>
          {#if isOpen}
            {#each byPart(s.list) as g (g.place?.part.id ?? "")}
              {#if g.place}
                {@const path = [...g.place.above, g.place.part.title].join(" › ")}
                {#if planShown(p.id)}<button class="part" data-kind={g.place.part.kind} title="{path}. Open it in the design tree" onclick={() => openPart(p.id, g.place!)}><span class="t">{g.place.part.title}</span></button>
                {:else}<span class="part" data-kind={g.place.part.kind} title={path}><span class="t">{g.place.part.title}</span></span>{/if}
                <div class="in">{#each g.list as f (f.id)}{@render row(f)}{/each}</div>
              {:else}{#each g.list as f (f.id)}{@render row(f)}{/each}{/if}
            {/each}
          {/if}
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
        {#if !features.list.length}<span class="small muted">Nothing is being built yet.</span>{/if}
      </div>
      {#if features.plan?.board}<button class="planned" onclick={() => openBoard(p.id)}>{planned ? `${planned} planned on the board` : "Open the board"}</button>
      {:else if !p.board && p.github_repo && app.settings?.github_enabled}
        <button class="planned" title="Choose a GitHub board in the project's settings, to plan ahead and link design docs" onclick={() => (app.view = { kind: "project", id: p.id, section: "settings" })}>Connect a board</button>
      {/if}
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
  .assistant { margin-bottom: 5px; font-weight: 600; }
  .sidebar .threads, .sidebar .spacer { flex: 1; }
  .threads { min-height: 75px; }
  .threads button, .menu button { width: 100%; }
  .threads button.active { box-shadow: inset 3px 0 var(--accent); }
  .inner { padding-left: 18px; }
  /* The title gets the full width and a second line, so long names stay tellable apart. What happens now is below it. */
  .thr { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: baseline; gap: 0 6px; padding-block: 5px; }
  .thr .num { color: var(--muted); font-size: 12px; font-variant-numeric: tabular-nums; }
  .thr .t { white-space: normal; overflow-wrap: anywhere; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; line-height: 1.3; }
  .thr .t:first-child, .thr .status { grid-column: 1 / -1; }
  .status, .count { font-size: 11.5px; color: var(--muted); }
  .status { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 450; }
  .thr.needs .status { color: color-mix(in srgb, var(--warn) 78%, var(--text)); }
  .thr.needs .status.bad { color: color-mix(in srgb, var(--bad) 78%, var(--text)); }
  .count { flex: none; }
  .grp { margin-top: 6px; font-weight: 600; }
  .grp.needs { color: color-mix(in srgb, var(--warn) 78%, var(--text)); }
  /* The part of the design tree, in the colour of its kind there. The work on it hangs below it. */
  .part { display: flex; align-items: center; gap: 6px; min-height: 26px; padding: 2px 6px 2px 8px; font-size: 12px; color: var(--muted); --hue: var(--muted); }
  .part::before { content: ""; flex: none; width: 7px; height: 7px; border-radius: 2px; background: var(--hue); }
  button.part:hover .t { text-decoration: underline; }
  .part[data-kind="System"] { --hue: var(--syn-title); }
  .part[data-kind="World"] { --hue: var(--kind-signoff); }
  .part[data-kind="Character"] { --hue: var(--claude); }
  .part[data-kind="Story"] { --hue: var(--kind-design); }
  .part[data-kind="Chapter"] { --hue: var(--warn); }
  .part[data-kind="Item"] { --hue: var(--bad); }
  .in { margin-left: 11px; padding-left: 4px; border-left: 1px solid var(--border); }
  .planned { border-top: 1px solid var(--border); border-radius: 0; margin-top: 6px; min-height: 40px; color: var(--accent); }
  .t { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .menu { position: absolute; inset: 100% 0 auto; z-index: 2; max-height: 40vh; padding: 5px; background: var(--surface); border: 1px solid var(--border); border-radius: 6px; box-shadow: 0 6px 20px #0003; }
</style>
