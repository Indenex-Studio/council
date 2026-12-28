<script lang="ts">
  import { tick, onMount } from "svelte";
  import { autoClear } from "../lib/flash.svelte";
  import { app } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { api, onEvent, type ParkStatus, type Parked, type Project } from "../lib/api.svelte";
  import { onForget } from "../lib/historyCache";
  import type { Relink } from "../lib/groupLists";
  import { category, sources, sourceRoute, type Source } from "../lib/parking";
  import { ago } from "../lib/knowledge";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";
  import Icon from "./ParkingIcon.svelte";
  import ParkedConversation from "./ParkedConversation.svelte";

  let { project }: { project: Project } = $props();

  const columns = ["parked", "next", "doing", "done"] as const;
  const tabs = [
    { id: "mine", label: "My ideas", hint: "Ideas you proposed or saved yourself." },
    { id: "missed", label: "Possibly missed", hint: "Requests or commitments that may still need a reply or follow-up." },
    { id: "all", label: "All", hint: "Older cards without a category appear here as Legacy." },
  ] as const;
  type Tab = typeof tabs[number];
  let tab = $state<Tab>(tabs[0]);
  let cards = $state.raw<Parked[]>([]);
  const projectId = $derived(project.id);
  let links = $state.raw(new Map<string, Source>());
  let checking = $state({ thread: true, chat: true });
  let loading = $state(true);
  let listError = $state(false);
  let linksError = $state(false);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let showDropped = $state(false);
  let adding = $state(false);
  let title = $state("");
  let detail = $state("");
  let scanning = $state(false);
  let scanMsg = $state<string | null>(null);
  let editing = $state<string | null>(null);
  let draft = $state({ title: "", detail: "" });
  let dragId = $state<string | null>(null);
  let over = $state<ParkStatus | null>(null);
  let selected = $state<string | null>(null);
  let lot: HTMLDivElement;
  let board = $state<HTMLDivElement>();
  let width = $state(0);
  const compact = $derived(width < 1120);
  let trigger: HTMLButtonElement | undefined;
  let position = { top: 0, left: 0 };
  let visit = 0;
  let listRequest = 0;
  let linkRequest = 0;
  let navigation = 0;

  const active = $derived(cards.filter(c => c.status !== "dropped"));
  const dropped = $derived(cards.filter(c => c.status === "dropped"));
  const filter = (t: Tab) => t.id === "all" ? active : active.filter(c => category(c) === t.id);
  const visible = $derived(filter(tab));
  const chosen = $derived(visible.find(c => c.id === selected));
  const sourceKey = (c: Parked) => c.source_kind + ":" + c.source_id;
  const sourceFor = (c: Parked) => links.get(sourceKey(c));
  const source = $derived(chosen && sourceFor(chosen));

  async function reload() {
    const id = projectId;
    const request = ++listRequest;
    try {
      const rows = await api.parkedList(id);
      if (request !== listRequest || projectId !== id) return;
      const own = rows.filter(c => c.project_id === id);
      if (!loading) {
        const known = new Set(cards.map(sourceKey));
        if (own.some(c => c.source_id && !sourceFor(c) && !known.has(sourceKey(c)))) loadLinks();
      }
      cards = own;
      listError = false;
      if (selected && !source) close();
    } catch {
      if (request === listRequest) listError = true;
    } finally {
      if (request === listRequest) loading = false;
    }
  }

  function loadLinks() {
    const id = projectId;
    const request = ++linkRequest;
    checking = { thread: true, chat: true };
    linksError = false;
    // A slow group listing must not hold up a verified worker, or vice versa.
    async function resolve(kind: "thread" | "chat") {
      let found: Map<string, Source>;
      try {
        found = kind === "thread" ? sources(id, await api.threadsList(id), []) : sources(id, [], await api.projectGroupChats(id));
      } catch {
        if (request !== linkRequest) return;
        linksError = true;
        found = new Map();
      }
      if (request !== linkRequest || projectId !== id) return;
      for (const [key, entry] of links) if (!key.startsWith(kind + ":")) found.set(key, entry);
      links = found;
      checking[kind] = false;
      if (selected && !source) close();
    }
    void resolve("thread");
    void resolve("chat");
  }

  $effect(() => {
    loadLinks();
    // The app also keys project pages. Guard outstanding commands and reads
    // when the route is replaced or the project prop changes in place.
    return () => {
      visit++; navigation++; linkRequest++; listRequest++;
      links = new Map();
      cards = [];
      loading = true;
      listError = linksError = false;
      selected = editing = dragId = over = null;
      tab = tabs[0];
      title = detail = "";
      scanMsg = err = null;
      adding = scanning = showDropped = false;
    };
  });
  $effect(() => {
    void projects.parkedTick;
    void reload();
  });

  onMount(() => {
    function invalidate(key?: string) {
      navigation++;
      linkRequest++;
      if (!key) links = new Map();
      else {
        const next = new Map(links);
        next.delete(key);
        links = next;
      }
      if (selected && !source) {
        close();
        err = "The conversation is no longer available in this project.";
      }
    }
    const forget = onForget(event => {
      if (!event || (event.kind === "project" && event.id === project.id)) {
        invalidate();
        cards = [];
        listRequest++;
      } else if (event.kind !== "project") {
        invalidate(event.kind + ":" + event.id);
        if (checking.thread || checking.chat) loadLinks();
      }
    });
    const relink = onEvent<Relink>("chat-relinked", e => {
      if (checking.chat || links.has("chat:" + e.chat_id) || e.previous_project_id === project.id || e.project_id === project.id) {
        invalidate("chat:" + e.chat_id);
        void loadLinks();
      }
    });
    const reconnect = onEvent("remote-reconnected", () => { invalidate(); void loadLinks(); void reload(); });
    return () => {
      forget();
      void relink.then(off => off());
      void reconnect.then(off => off());
    };
  });

  function setTab(t: Tab) {
    if (tab.id === t.id) return;
    navigation++;
    selected = null;
    tab = t;
    showDropped = false;
  }

  async function toggle(c: Parked, button: HTMLButtonElement) {
    if (selected === c.id) return close();
    navigation++;
    if (!selected) position = { top: lot.scrollTop, left: board?.scrollLeft ?? 0 };
    trigger = button;
    selected = c.id;
    await tick();
    if (!compact && selected === c.id) button.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }

  async function close() {
    const token = ++navigation;
    selected = null;
    await tick();
    if (token !== navigation || !lot) return;
    lot.scrollTop = position.top;
    if (board) board.scrollLeft = position.left;
    if (trigger?.isConnected) trigger.focus({ preventScroll: true });
    else lot.focus({ preventScroll: true });
  }

  async function goSource(c: Parked) {
    const origin = sourceFor(c);
    if (!origin) return;
    const token = ++navigation;
    try {
      const route = await sourceRoute(origin);
      if (token !== navigation || project.id !== origin.project || !cards.some(k => k.id === c.id && sourceFor(k) === origin)) return;
      app.focusItem = c.source_item;
      app.view = route;
    } catch {
      if (token === navigation) {
        err = "Can’t open this conversation in the current project.";
        void loadLinks();
      }
    }
  }

  async function run(f: () => Promise<unknown>) {
    const token = visit;
    err = null;
    try {
      await f();
      if (token !== visit) return false;
      await reload();
      return token === visit;
    } catch (e) {
      if (token === visit) err = String(e);
      return false;
    }
  }
  const move = (c: Parked, s: ParkStatus) => run(() => api.parkedUpdate(c.id, c.title, c.detail, s));

  async function add() {
    if (!title.trim()) return;
    let destination: Tab = tabs[2];
    if (await run(async () => {
      const added = await api.parkedAdd(project.id, title.trim(), detail.trim());
      if (added && category(added) === "mine") destination = tabs[0];
    })) {
      title = detail = "";
      adding = false;
      setTab(destination);
    }
  }

  async function scan() {
    const token = visit;
    scanning = true;
    scanMsg = null;
    try {
      const n = await api.parkedScan(project.id);
      if (token !== visit) return;
      scanMsg = n ? `Found ${n} new side idea${n === 1 ? "" : "s"}.` : "Nothing new found.";
      await reload();
      void loadLinks();
    } catch (e) {
      if (token === visit) err = String(e);
    } finally {
      if (token === visit) scanning = false;
    }
  }

  function startEdit(c: Parked) {
    editing = c.id;
    draft = { title: c.title, detail: c.detail };
  }
  async function saveEdit(c: Parked) {
    if (await run(() => api.parkedUpdate(c.id, draft.title.trim() || c.title, draft.detail, c.status))) editing = null;
  }
  async function remove(c: Parked) {
    if (!confirm(`Delete “${c.title}”? (Drop keeps it out of the way but recoverable.)`)) return;
    await run(() => api.parkedDelete(c.id));
  }

  async function pickUp(c: Parked) {
    const ok = await run(async () => {
      await api.projectChatSend(c.project_id, `Let's pick up this parked idea: **${c.title}**${c.detail ? `\n\n${c.detail}` : ""}\n\n(Parking lot card ${c.id}; move it with update_parked when it's done.)`);
      await api.parkedUpdate(c.id, c.title, c.detail, "doing");
    });
    if (ok) app.view = { kind: "project", id: c.project_id, section: "chat" };
  }

  function onDrop(s: ParkStatus) {
    const c = visible.find(x => x.id === dragId);
    over = dragId = null;
    if (c && c.status !== s) void move(c, s);
  }
</script>

<svelte:window onkeydown={e => {
  if (source && e.key === "Escape" && !app.switcherOpen && !e.defaultPrevented) { e.preventDefault(); void close(); }
}} />

<div class="pl" bind:clientWidth={width}>
  <div class="row top" inert={compact && !!source}>
    <div class="grow"><div class="small muted project">{project.name}</div><h1>Parking lot</h1></div>
    <button onclick={scan} disabled={scanning || !project.coordinator_account_id}
      title={project.coordinator_account_id ? "Read recent conversations using the coordinator’s account" : "Pick the coordinator’s account first"}>
      <Icon name="search" />{scanning ? "Looking…" : "Look for side ideas"}
    </button>
  </div>
  {#if scanMsg}<div class="small muted" role="status">{scanMsg}</div>{/if}
  {#if err}<div role="alert" class="error-box small">{err}</div>{/if}
  <div class="workspace">
    <div class="lot" bind:this={lot} inert={compact && !!source} tabindex="-1">
      <button class="mobileAdd" aria-expanded={adding} onclick={() => (adding = !adding)}><Icon name={adding ? "close" : "plus"} />{adding ? "Cancel" : "Park an idea"}</button>
      <form class="card add row" class:adding onsubmit={e => { e.preventDefault(); void add(); }}>
        <input class="grow" type="text" bind:value={title} placeholder="Park an idea…" aria-label="Idea" />
        <input class="grow det" type="text" bind:value={detail} placeholder="Why / context (optional)" aria-label="Context" />
        <MicButton onText={t => (title ? (detail = joinText(detail, t)) : (title = t))} />
        <button class="primary" disabled={!title.trim()}>Park</button>
      </form>

      <div class="row views" role="group" aria-label="Idea categories">
        {#each tabs as t}
          <button class="tab ghost" aria-pressed={tab.id === t.id} onclick={() => setTab(t)}>{t.label}<span class="count">{filter(t).length}</span></button>
        {/each}
      </div>
      <div class="row hint small muted">
        <span class="grow">{tab.hint}{app.settings?.parking_auto === false ? " Automatic scanning is off." : ""}</span>
        <span class="dragHint"><Icon name="grip" size={14} />Drag cards to move them</span>
      </div>
      {#if listError || linksError}
        <div class="row error-box small" role="alert">
          <span class="grow">{listError ? "Couldn’t refresh the parking lot." : "Some conversation links couldn’t be checked."}</span>
          <button onclick={() => { void reload(); void loadLinks(); }}>Try again</button>
        </div>
      {/if}
      {#if loading}
        <p class="muted" role="status">Loading cards…</p>
      {:else if !visible.length && !listError}
        <div class="empty">
          <Icon name="empty" size={26} />
          <strong>{tab.id === "missed" ? "No overlooked requests found" : "No ideas saved yet"}</strong>
          {#if tab.id !== "missed"}Park an idea here or choose Park on a message.{/if}
          {#if active.length && tab.id !== "all"}
            <button class="link ghost" onclick={() => setTab(tabs[2])}>View all cards ({active.length}) <Icon name="right" /></button>
          {/if}
        </div>
      {:else if visible.length}
        <div class="board" bind:this={board}>
          {#each columns as status, i}
            {@const rows = visible.filter(k => k.status === status)}
            {@const name = status[0].toUpperCase() + status.slice(1)}
            <section class="col" aria-label={name} class:over={over === status}
              ondragover={e => { e.preventDefault(); over = status; }}
              ondragleave={() => (over = over === status ? null : over)}
              ondrop={e => { e.preventDefault(); onDrop(status); }}>
              <header class="row"><span class={status}><Icon name={status} /></span>{name}<span class="grow"></span><span class="count">{rows.length}</span></header>
              {#each rows as k (k.id)}
                {@const link = sourceFor(k)}
                {@const open = chosen?.id === k.id && !!source}
                <article class="card pcard" class:drag={dragId === k.id} class:open draggable={editing !== k.id}
                  ondragstart={() => (dragId = k.id)} ondragend={() => { dragId = null; over = null; }}>
                  {#if editing === k.id}
                    <input type="text" bind:value={draft.title} aria-label="Title" />
                    <textarea rows="3" bind:value={draft.detail} aria-label="Context"></textarea>
                    <div class="row small"><span class="grow"></span><button class="ghost" onclick={() => (editing = null)}>Cancel</button><button class="primary" onclick={() => saveEdit(k)}>Save</button></div>
                  {:else}
                    <span class="grip"><Icon name="grip" size={15} /></span>
                    {#if tab.id === "all"}
                      <span class={"tag " + category(k)}>{category(k) === "mine" ? "My idea" : category(k) === "missed" ? "Possibly missed" : "Legacy"}</span>
                    {/if}
                    <button class="ghost title" onclick={() => startEdit(k)} title="Edit">{k.title}</button>
                    {#if k.detail}<div class="detail muted">{k.detail}</div>{/if}
                    <div class="row meta muted">
                      {#if link}
                        <button class="ghost link" onclick={() => goSource(k)} title={"Open " + link.title}>
                          <span>{link.kind === "group" ? "Group · " : ""}{link.title}</span><Icon name="jump" size={13} />
                        </button>
                      {:else}
                        <span>{!k.source_id && category(k) === "mine" ? "Added manually" : k.by_label}</span>
                      {/if}
                      <span class="grow"></span>{ago(k.created_at)}
                    </div>
                    {#if link}
                      <button class="conv" aria-expanded={open} onclick={e => toggle(k, e.currentTarget)}>
                        <Icon name="chat" size={15} />{open ? "Conversation open" : "View conversation"}<span class="grow"></span>
                        <Icon name={open ? "close" : "right"} size={15} />
                      </button>
                    {:else}
                      <div class="nosrc"><Icon name="none" size={15} />{!k.source_id ? "No linked conversation" :
                        k.source_kind && checking[k.source_kind] ? "Checking conversation…" : "Chat unavailable"}</div>
                    {/if}
                    <div class="row acts muted">
                      <button class="ghost" onclick={() => move(k, columns[i-1])} disabled={i === 0} aria-label="Move left"><Icon name="left" /></button>
                      <button class="ghost" onclick={() => move(k, columns[i+1])} disabled={i === columns.length - 1} aria-label="Move right"><Icon name="right" /></button>
                      <span class="grow"></span>
                      <button class="ghost edit" onclick={() => startEdit(k)} aria-label="Edit"><Icon name="edit" size={14} /></button>
                      {#if k.status !== "done" && k.status !== "doing" && project.coordinator_account_id}
                        <button class="ghost" onclick={() => pickUp(k)} title="Hand it to the coordinator now">Pick up</button>
                      {/if}
                      <button class="ghost" onclick={() => move(k, "dropped")} title="Not doing it (kept under Dropped)">Drop</button>
                    </div>
                  {/if}
                </article>
              {:else}
                <div class="none muted">No cards here</div>
              {/each}
            </section>
          {/each}
        </div>
      {/if}

      {#if dropped.length}
        <button class="ghost droppedToggle" aria-expanded={showDropped} onclick={() => (showDropped = !showDropped)}>
          <Icon name={showDropped ? "down" : "right"} size={15} />Dropped ({dropped.length})
        </button>
        {#if showDropped}
          <div class="dropped">
            {#each dropped as k (k.id)}
              <div class="row small"><span class="grow muted strike">{k.title}</span><button class="ghost" onclick={() => move(k, "parked")}>Restore</button><button class="ghost danger" onclick={() => remove(k)}>Delete</button></div>
            {/each}
          </div>
        {/if}
      {/if}
    </div>
    {#if chosen && source}
      {#key JSON.stringify([project.id, chosen.id, chosen.source_item, source])}
        <ParkedConversation card={chosen} {source} projectName={project.name} {compact} {close} jump={() => chosen && goSource(chosen)} />
      {/key}
    {/if}
  </div>
</div>

<style>
  .pl { position: relative; height: 100%; display: flex; flex-direction: column; gap: 18px; padding: 24px 25px; container-type: inline-size; }
  .top { padding-right: 44px; }
  h1 { margin: 0; font-size: 22px; font-weight: 650; letter-spacing: -.45px; }
  .top button { font-size: 13px; padding: 7px 12px; font-weight: 500; }
  .workspace { display: flex; gap: 22px; min-height: 0; flex: 1; }
  .lot { min-width: 0; flex: 1; overflow: auto; overflow-anchor: none; }
  button, .nosrc, .dragHint { display: inline-flex; align-items: center; justify-content: center; gap: 6px; }
  .mobileAdd, .project { display: none; }
  .add { padding: 8px; flex-wrap: wrap; }
  .add input { min-width: 160px; }
  .det { flex: 1.55; }
  .add .primary { font-weight: 600; padding: 6px 17px; }
  .views { border-bottom: 1px solid var(--border); gap: 22px; margin-top: 14px; }
  .tab { border-width: 0 0 2px; border-radius: 0; padding: 9px 3px 10px; color: var(--muted); font-weight: 530; margin-bottom: -1px; }
  .count { font-size: 12px; font-weight: 530; min-width: 21px; background: var(--hover); border-radius: 6px; line-height: 19px; text-align: center; padding-inline: 5px; color: var(--muted); font-variant-numeric: tabular-nums; }
  .tab[aria-pressed="true"] { color: var(--accent); border-color: currentColor; font-weight: 650; }
  .tab[aria-pressed="true"] .count { background: var(--selected); color: inherit; }
  .hint { padding: 13px 2px 15px; }
  .board { display: grid; grid-template-columns: repeat(4, minmax(218px, 1fr)); gap: 10px; overflow-x: auto; padding-bottom: 6px; }
  .col { display: flex; flex-direction: column; gap: 10px; min-width: 0; min-height: 120px; padding: 9px; border-radius: var(--radius); background: color-mix(in srgb,var(--hover) 69%,transparent); }
  .col.over { outline: 1px dashed var(--accent); outline-offset: -1px; background: color-mix(in srgb,var(--accent) 8%,transparent); }
  header { font-weight: 620; padding: 3px 4px 4px; gap: 7px; letter-spacing: -.12px; }
  header span { display: flex; justify-content: center; }
  .parked { color: var(--muted); }
  .next, .link { color: var(--accent); }
  .doing { color: var(--warn); }
  .done { color: var(--ok); }
  .pcard { position: relative; padding: 12px; min-width: 0; display: flex; flex-direction: column; overflow-wrap: anywhere; cursor: grab; }
  .pcard:has(input) { gap: 6px; cursor: default; }
  .pcard.drag { opacity: .5; }
  .pcard.open { box-shadow: inset 0 0 0 .5px var(--accent), 0 0 0 2px var(--selected); border-color: var(--accent); }
  .grip { position: absolute; top: 13px; right: 7px; color: var(--muted); opacity: .68; }
  .tag { align-self: flex-start; margin-bottom: 8px; font-size: 11.5px; font-weight: 580; border-radius: 4px; padding: 1px 6px; background: var(--hover); color: var(--muted); }
  .tag.missed { color: var(--warn); background: color-mix(in srgb,var(--warn) 10%,transparent); }
  .tag.mine { color: var(--accent); background: color-mix(in srgb,var(--accent) 9%,transparent); }
  .title { padding: 0; border: 0; justify-content: flex-start; text-align: left; font-weight: 630; font-size: 14.5px; line-height: 1.35; letter-spacing: -.18px; }
  .grip + .title { margin-right: 11px; }
  .detail { font-size: 13px; line-height: 1.47; margin-top: 6px; display: -webkit-box; -webkit-line-clamp: 3; line-clamp: 3; -webkit-box-orient: vertical; overflow: hidden; }
  .meta { font-size: 12px; margin: 12px 0 9px; gap: 3px; white-space: nowrap; }
  .link { min-width: 0; padding: 0; gap: 2px; border: 0; font-weight: 510; }
  .link span, .meta > span { min-width: 0; overflow: hidden; text-overflow: ellipsis; }
  .conv, .nosrc { border-radius: 6px; padding: 6px 8px; font-size: 12.5px; line-height: 18px; font-weight: 520; }
  .open .conv { background: var(--selected); color: var(--accent); border-color: transparent; font-weight: 580; gap: 4px; letter-spacing: -.1px; }
  .nosrc { color: var(--muted); justify-content: flex-start; background: var(--hover); font-weight: 430; border: 1px solid transparent; }
  .acts { margin: 9px -5px -6px; gap: 2px; }
  .acts button { padding: 4px; border: 0; font-size: 12px; font-weight: 470; min-height: 26px; }
  .acts button:disabled { opacity: .35; }
  .acts .edit { padding-inline: 5px; }
  .none { font-size: 13px; text-align: center; padding: 24px 0 30px; border-radius: 7px; border: 1px dashed color-mix(in srgb,var(--muted) 34%,transparent); }
  .empty { display: flex; flex-direction: column; gap: 9px; padding: 50px 8px; align-items: center; color: var(--muted); text-align: center; }
  .empty strong { font-size: 16px; color: var(--text); }
  .droppedToggle { margin-top: 5px; font-size: 13px; font-weight: 520; color: var(--muted); padding: 5px 3px; }
  .dropped { display: flex; flex-direction: column; gap: 4px; max-width: 640px; }
  .strike { text-decoration: line-through; overflow-wrap: anywhere; }
  @container (max-width: 700px) {
    .board { grid-template-columns: 1fr; gap: 14px; }
    .dragHint, .grip { display: none; }
    .views { justify-content: space-between; gap: 4px; }
    .add:not(.adding) { display: none; }
    .mobileAdd { display: flex; width: 100%; justify-content: flex-start; color: var(--accent); font-weight: 530; }
    .mobileAdd, .tab, .acts button, .meta, .link, .conv, .nosrc, .dropped button, .droppedToggle { min-height: 44px; }
    .tab { padding-inline: 2px; }
    .add { margin-top: 8px; }
    .pcard { padding: 15px; }
    .title { font-size: 16px; }
    .detail { font-size: 14px; }
    .meta { margin: 4px 0; font-size: 13px; }
    .conv, .nosrc { padding: 9px 12px; font-size: 14px; }
    .conv { color: var(--accent); }
    .acts { margin: 6px -7px -9px; gap: 5px; flex-wrap: wrap; }
    .acts button { min-width: 44px; font-size: 13.5px; padding: 6px 8px; }
  }
  @media (max-width: 760px) {
    .pl { padding: 16px; gap: 14px; }
    .top { padding: 0; }
    .project { display: block; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
    h1 { font-size: 21px; line-height: 1.2; }
    .top button { min-height: 42px; }
  }
  @container (max-width: 340px) {
    .tab { font-size: 12.5px; gap: 3px; }
    .tab .count { padding-inline: 2px; min-width: 16px; }
  }
</style>
