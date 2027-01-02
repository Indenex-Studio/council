<script lang="ts">
  import { tick } from "svelte";
  import { app, type View } from "./state.svelte";
  import { projects } from "./projects.svelte";
  import { layout } from "./remote.svelte";
  import { remoteState } from "./api.svelte";
  import AccountUsage, { DOT, HEALTH } from "./AccountUsage.svelte";
  import { trail } from "./back.svelte";
  import { openLayer } from "./layers";
  import { assistant } from "./assistant.svelte";
  import { designEnabled } from "./design/enabled.svelte";

  let { projectId, focused, changeFocus, conversation }: {
    projectId?: string;
    focused: boolean;
    changeFocus: (on: boolean) => void;
    conversation: () => View;
  } = $props();

  // Direct tabs, and categories that open a short menu.
  const groups = [
    { tabs: [["chat", "Command"]] },
    { tabs: [["focus", "Focus"]] },
    { name: "Work", tabs: [["orchestration", "Operations"], ["map", "Map"], ["review", "Review"], ["timeline", "Timeline"], ["board", "Board"]] },
    { tabs: [["inbox", "Inbox"]] },
    { name: "Library", tabs: [["visuals", "Studio"], ["artifacts", "Artifacts"], ["files", "Files"], ["knowledge", "Knowledge"], ["parking", "Parking lot"],
      // Last, so that the others stay where they are when it appears.
      ["design", "Design"]] },
  ] as const satisfies readonly { name?: string; tabs: readonly (readonly [string, string])[] }[];
  type Tab = typeof groups[number]["tabs"][number][0];
  const inChat = $derived(app.view.kind === "ask" || app.view.kind === "thread" ||
    (app.view.kind === "project" && ["group", "chat"].includes(app.view.section)));
  const active = $derived(focused ? "focus" : inChat ? "chat" :
    app.view.kind === "project" ? app.view.section :
    app.view.kind === "artifacts" ? "artifacts" : null);
  $effect(() => { if (projectId) void designEnabled.load(projectId); });
  // Only projects that turned the Design Studio on show its tab, and only those with a GitHub board show Board.
  const shown = $derived(groups.map(g => ({
    name: "name" in g ? g.name : undefined,
    tabs: (g.tabs as readonly (readonly [Tab, string])[]).filter(([id]) =>
      id === "design" ? projectId && designEnabled.on[projectId] : id === "board" ? current?.board : true),
  })));
  const current = $derived(projects.list.find(p => p.id === projectId));
  // A project-only destination chosen from Ask continues after selecting a project.
  let pending: Exclude<Tab, "focus"> = "chat";
  let strip: HTMLElement;
  let picker: HTMLDetailsElement;
  let menu: HTMLButtonElement;
  let activity: HTMLButtonElement;
  let cog: HTMLButtonElement;
  let backButton: HTMLButtonElement;
  // The open category. Its menu is fixed to the window, because the strip scrolls and would cut it off.
  let category = $state<string | null>(null);
  const USAGE = "Usage";
  /** The account that is worst off, so trouble shows without opening the list. */
  const worst = $derived((["signed_out", "limited", "unknown", "ok"] as const).find(h => app.accounts.some(a => app.accountHealth(a.id) === h)));
  let opener: HTMLButtonElement | undefined;
  let place = $state({ left: 0, top: 0 });
  function toggleCategory(name: string, button: HTMLButtonElement) {
    opener = button;
    category = category === name ? null : name;
    follow();
  }
  /** Keeps the menu under its button when the strip scrolls, which focusing the button can start. */
  function follow() {
    if (!opener) return;
    const at = opener.getBoundingClientRect();
    place = { left: Math.max(8, Math.min(at.left, innerWidth - (category === USAGE ? 288 : 208))), top: at.bottom + 5 };
  }
  $effect(() => {
    if (category) return openLayer({ close: () => (category = null), opener });
  });
  $effect(() => {
    void app.view;
    category = null;
  });

  function reveal() {
    strip.querySelector<HTMLElement>('[aria-current]')?.scrollIntoView?.({ inline: "center", block: "nearest" });
  }
  $effect(() => {
    void active;
    reveal();
  });

  function closePicker() {
    if (!picker.open) return;
    pending = "chat";
    picker.open = false;
    picker.querySelector("summary")?.focus();
  }
  function dismiss(e: Event) {
    if (category && e.target instanceof Node && !opener?.parentElement?.contains(e.target)) category = null;
    if (picker.open && e.target instanceof Node && !picker.contains(e.target)) {
      picker.open = false;
      pending = "chat";
    }
  }
  function choose(id?: string) {
    const section = pending;
    closePicker();
    app.view = id ? { kind: "project", id, section } : { kind: "project_new" };
  }
  function appearance(target: "theme" | "type") {
    app.view = { kind: "settings", appearance: target };
  }
  function select(tab: Tab) {
    // The menu goes away with the item that was clicked, so its category keeps the focus.
    if (category) {
      category = null;
      opener?.focus({ preventScroll: true });
    }
    if (tab === "chat" || tab === "focus") {
      if (!inChat) app.view = conversation();
      changeFocus(tab === "focus");
    } else if (current) app.view = { kind: "project", id: current.id, section: tab };
    else if (tab === "artifacts") app.view = { kind: "artifacts" };
    else {
      pending = tab;
      picker.open = true;
      picker.querySelector("summary")?.focus();
    }
  }
  async function back() {
    await trail.back();
    await tick();
    // A button that is switched off loses the keyboard focus.
    if (!trail.can && (document.activeElement === document.body || document.activeElement === backButton)) focusTab();
  }
  function openThreads() {
    if (focused) changeFocus(false);
    if (layout.narrow) {
      app.rightOpen = false;
      layout.navOpen = !layout.navOpen;
      if (!layout.navOpen) return;
    }
    void tick().then(() => document.querySelector<HTMLElement>("nav.sidebar button")?.focus());
  }
  function toggleActivity() {
    if (focused) changeFocus(false);
    layout.navOpen = false;
    const hide = !focused && app.rightOpen && app.rightTab === "workers";
    app.rightTab = "workers";
    app.rightOpen = !hide;
    if (layout.narrow && !hide) void tick().then(() => document.querySelector<HTMLElement>(".pane .close")?.focus());
  }
  const beside = $derived(app.rightOpen && !focused && app.rightTab === "assistant" && app.view.kind !== "assistant");
  function toggleAssistant() {
    if (focused) changeFocus(false);
    layout.navOpen = false;
    if (beside) { app.rightOpen = false; return; }
    assistant.show();
    void tick().then(() => document.querySelector<HTMLElement>(".pane textarea, .pane .close")?.focus());
  }
  /** The button that shows and hides a rail. */
  export function railButton(side: "left" | "right") {
    return side === "left" ? menu : activity;
  }
  export function focusTab() {
    (strip.querySelector<HTMLElement>('[aria-current]') ?? cog).focus({ preventScroll: true });
  }
</script>

<svelte:window onresize={() => { category = null; reveal(); }} onpointerdown={dismiss} onfocusin={dismiss}
  onkeydown={(e) => { if (e.key === "Escape" && picker.open) { e.preventDefault(); closePicker(); } }} />
<header>
  <div class="tools">
    <button class="brand" bind:this={menu} aria-label="Threads" title="Threads"
      aria-expanded={!focused && (!layout.narrow || layout.navOpen)}
      onclick={openThreads}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="6"/><circle cx="12" cy="12" r="2"/></svg>
      <strong>Council</strong>
    </button>
    <button class="back" bind:this={backButton} aria-label="Back" title="Back" disabled={!trail.can} onclick={back}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M19 12H5m6-6-6 6 6 6"/></svg>
    </button>
    <details class="sidebar" bind:this={picker} ontoggle={(e) => {
      if (!e.currentTarget.open) pending = "chat";
      else e.currentTarget.querySelector(".active")?.scrollIntoView?.({block:"nearest"});
    }}>
      <summary aria-label="Select project" title={current?.name ?? "Select project"}>
        <span>{current?.name ?? "Projects"}</span>
        <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg>
      </summary>
      <div class="switcher">
        <button onclick={() => choose()}>+ New project</button>
        {#each projects.list as p (p.id)}
          <button class="project" class:active={p.id === projectId} aria-current={p.id === projectId ? "true" : undefined}
            onclick={() => choose(p.id)}><span class="t">{p.name}</span></button>
        {/each}
      </div>
    </details>
    <button class="cog" class:active={app.view.kind === "settings"} bind:this={cog} aria-label="Settings" title="Settings"
      aria-current={app.view.kind === "settings" ? "page" : undefined} onclick={() => app.view = { kind: "settings" }}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-2.8 1.17V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-2.9-1.08l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 3.09 14H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.28-2.9l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 10 3.09V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 2.8 1.18l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 20.91 10H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z"/></svg>
    </button>
    <nav aria-label="Workspace" bind:this={strip} onscroll={follow}>
      {#snippet tab([id, title]: readonly [Tab, string])}
        <button class:active={active === id} aria-current={active === id ? "page" : undefined}
          onfocus={(e) => e.currentTarget.scrollIntoView?.({ inline: "nearest", block: "nearest" })}
          onmousedown={(e) => { if (id === "focus" && !focused) e.preventDefault(); }}
          title={id === "focus" && focused ? "Exit Focus (Esc)" : title}
          onclick={() => select(id === "focus" && focused ? "chat" : id)}>{title}{#if id === "parking" && current && projects.parkedCount[current.id]} <small>{projects.parkedCount[current.id]}</small>{/if}</button>
      {/snippet}
      {#each shown as g}
        {#if g.name}
          {@const open = g.tabs.find(([id]) => id === active)}
          <div class="category">
            <button class:active={!!open} aria-current={open ? "true" : undefined} aria-expanded={category === g.name}
              onfocus={(e) => e.currentTarget.scrollIntoView?.({ inline: "nearest", block: "nearest" })}
              onclick={(e) => toggleCategory(g.name!, e.currentTarget)}>{g.name}{#if open}<span class="current">{` · ${open[1]}`}</span>{/if}
              <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg></button>
            {#if category === g.name}
              <div class="menu" style:left="{place.left}px" style:top="{place.top}px">{#each g.tabs as t (t[0])}{@render tab(t)}{/each}</div>
            {/if}
          </div>
        {:else}{@render tab(g.tabs[0])}{/if}
      {/each}
      <div class="category">
        <button aria-expanded={category === USAGE} title={worst && worst !== "ok" ? `Usage: an account needs a look (${HEALTH[worst].toLowerCase()})` : "Usage"}
          onfocus={(e) => e.currentTarget.scrollIntoView?.({ inline: "nearest", block: "nearest" })}
          onclick={(e) => toggleCategory(USAGE, e.currentTarget)}>{USAGE}{#if worst}<span class="dot {DOT[worst]}"></span>{/if}
          <svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 9 6 6 6-6"/></svg></button>
        {#if category === USAGE}
          <div class="menu usage" style:left="{place.left}px" style:top="{place.top}px"><AccountUsage /></div>
        {/if}
      </div>
    </nav>
    <button class="search" aria-label="Quick switcher" title="Quick switcher (Ctrl/Cmd+K)" onclick={() => app.switcherOpen = true}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10" cy="10" r="8"/><path d="m16 16 6 6"/></svg>
    </button>
    <button aria-label="Theme" title="Theme" onclick={() => appearance("theme")}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 2a10 10 0 1 0 0 20c4 0-1-7 4-7 9 0 7-13-4-13Z"/><path stroke-width="3" d="M7 11h.1M11 7h.1M16 8h.1"/></svg>
    </button>
    <button aria-label="Typography" title="Typography" onclick={() => appearance("type")}>Aa</button>
    {#if app.view.kind !== "assistant"}<button aria-label={assistant.waiting ? "Assistant, waits for your answer" : "Assistant"} title="Ask the assistant about this page" aria-expanded={beside} onclick={toggleAssistant}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3l9 9-9 9-9-9Zm0 5l4 4-4 4-4-4Z"/></svg>{#if assistant.waiting}<span class="dot warn"></span>{/if}
    </button>{/if}
    <button bind:this={activity} aria-label="Activity" title="Activity" aria-expanded={app.rightOpen && !focused && app.rightTab === "workers"} onclick={toggleActivity}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 12h5l3-9 4 18 3-9h5"/></svg>
    </button>
  </div>
  {#if remoteState.offline}<div role="status">Offline</div>{/if}
</header>

<style>
  /* T617 supplies nav tokens. Keep the approved shell colours on pre-token builds. */
  header {
    --bar: #e5ceb0;
    --tab: #fff5e5;
    --selected-tab: #50362b;
    --selected-label: #fffcf5;
    background: var(--nav-bar, var(--bar)); grid-column: 1 / -1; min-width: 0; flex: none; padding-top: env(safe-area-inset-top); }
  :global([data-theme="dark"]) header {
    --bar: #332c2a;
    --tab: #493e39;
    --selected-tab: #ffc29d;
    --selected-label: #241f20;
  }
  .tools, button, summary, nav { display: flex; align-items: center; }
  .tools { padding: 10px 32px; gap: 6px; }
  button, summary { color: var(--text); background: transparent; border: none; font-size: 14px; font-weight: 550; min-height: 41px; padding: 0 18px; border-radius: 14px; gap: 8px; cursor: pointer; }
  button:hover, summary:hover { background: var(--hover); }
  button:focus-visible, summary:focus-visible { outline: 2px solid var(--accent); outline-offset: -3px; }
  svg { width: 22px; height: 22px; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; flex: none; }
  .tools > button { font-size: 18px; padding: 0 10px; justify-content: center; }
  .tools .brand { padding: 0; margin-right: 18px; font-size: 20px; }
  .brand svg { width: 28px; height: 28px; }
  details { position: relative; min-width: 0; }
  summary, nav > button, .category > button { background: var(--nav-tab, var(--tab)); }
  summary { max-width: 30vw; border-radius: 10px; padding: 0 14px; }
  summary::-webkit-details-marker { display: none; }
  summary span { white-space: nowrap; text-overflow: ellipsis; overflow: hidden; }
  .switcher { position: absolute; top: calc(100% + 5px); z-index: 18; width: min(320px, 80vw); padding: 6px; max-height: 65dvh; overflow-y: auto; background: var(--surface); border: 1px solid var(--border); border-radius: 12px; box-shadow: 0 6px 20px #0002; }
  .switcher button { width: 100%; text-align: left; overflow-wrap: anywhere; font-size: 14px; justify-content: flex-start; }
  /* One row with the rest of the header, or a row of its own below it when the window is narrow. */
  nav { flex: 1; min-width: 0; justify-content: safe center; gap: 8px; overflow-x: auto; padding: 0 12px; scrollbar-width: thin; scroll-padding-inline: 12px; }
  nav button { flex: none; white-space: nowrap; }
  .category { flex: none; }
  .category > button { gap: 0; padding-right: 12px; }
  .category svg { width: 16px; height: 16px; margin-left: 5px; }
  .category .dot { margin-left: 7px; }
  .current { white-space: pre; font-weight: 450; }
  .menu { position: fixed; z-index: 18; width: 200px; display: grid; gap: 2px; padding: 6px; background: var(--surface); border: 1px solid var(--border); border-radius: 12px; box-shadow: 0 6px 20px #0002; }
  .usage { width: min(280px, calc(100vw - 16px)); }
  button.active { background: var(--nav-active, var(--selected-tab)); color: var(--nav-active-text, var(--selected-label)); }
  [role=status] { color: var(--warn); text-align: center; }
  @media(max-width:1200px) {
    .tools { flex-wrap: wrap; }
    .search { margin-left: auto; }
    nav { order: 1; flex: 1 0 100%; gap: 4px; padding: 5px 0 4px; }
  }
  @media(max-width:950px) {
    .tools { padding: 6px 8px; gap: 1px; }
    .tools > button { padding: 0 8px; }
    .tools .brand { margin-right: 6px; }
    strong { display: none; }
    summary { padding: 0 7px; max-width: 40vw; gap: 2px; }
    nav > button, .category > button { padding: 0 10px; }
    .category > button { padding-right: 6px; }
    .category svg { margin-left: 2px; }
  }
  @media(max-width:600px) {
    /* The project's name takes what the buttons leave, so a long one is cut instead of starting a second row. */
    details { flex: 1 1 0; min-width: 64px; }
    summary { width: fit-content; max-width: 100%; }
  }
  /* A phone keeps the buttons in one row. */
  @media(max-width:480px) {
    .tools > button { padding: 0 5px; }
    .tools .brand { margin-right: 0; }
  }
</style>
