<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  // A project's parking lot: side ideas, tangents and "later"s from conversations, on a small board.
  // Each card moves with its Move menu and links back to where it came from.
  import { tick } from "svelte";
  import { app } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { api, type ParkStatus, type Parked, type Project } from "../lib/api.svelte";
  import { openLayer } from "../lib/layers";
  import { ago } from "../lib/knowledge";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";

  let { project }: { project: Project } = $props();

  const COLS: { id: ParkStatus; label: string }[] = [
    { id: "parked", label: "Parked" },
    { id: "next", label: "Next" },
    { id: "doing", label: "Doing" },
    { id: "done", label: "Done" },
  ];
  const TABS = [["mine", "My ideas"], ["missed", "Possibly missed"], ["all", "All"]] as const;

  let cards = $state<Parked[]>([]);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let showDropped = $state(false);
  let title = $state("");
  let detail = $state("");
  let scanning = $state(false);
  let scanMsg = $state<string | null>(null);
  let editing = $state<string | null>(null);
  let draft = $state({ title: "", detail: "" });
  // All first: a card must never be out of sight just because Council or a worker parked it.
  let tab = $state<(typeof TABS)[number][0]>("all");
  let adding = $state(false);
  let addButton = $state<HTMLButtonElement>();
  let menu = $state<{ id: string; kind: "move" | "more" } | null>(null);
  let page: HTMLElement;
  /** Every thread of the project, seats included. Undefined until it is read. */
  let threadIds = $state.raw<Set<string>>();

  $effect(() => {
    void projects.parkedTick;
    api.parkedList(project.id).then((c) => (cards = c)).catch((e) => (err = String(e)));
  });

  $effect(() => {
    void projects.loadGroupChats(project.id, true);
    api.threadsList(project.id).then((list) => (threadIds = new Set(list.map((t) => t.id)))).catch(() => {});
  });

  // `parking.rs` signs what it found by itself. The user's cards carry their name in Council.
  const origin = (c: Parked) => c.by_label === "Caught automatically" ? "missed"
    : c.by_label === "You" || c.by_label === app.settings?.user_name ? "mine" : "other";
  const kind = (c: Parked) => ({ mine: "My idea", missed: "Possibly missed", other: `From ${c.by_label}` })[origin(c)];
  const shown = $derived(tab === "all" ? cards : cards.filter((c) => origin(c) === tab));
  const col = (s: ParkStatus) => shown.filter((c) => c.status === s);
  const dropped = $derived(shown.filter((c) => c.status === "dropped"));

  async function run(f: () => Promise<unknown>) {
    err = null;
    try {
      await f();
      cards = await api.parkedList(project.id);
    } catch (e) {
      err = String(e);
    }
  }
  const card = (id: string, control: string) => page.querySelector<HTMLElement>(`[data-card="${id}"] ${control}`);
  async function move(c: Parked, s: ParkStatus) {
    menu = null;
    await run(() => api.parkedUpdate(c.id, c.title, c.detail, s));
    // The card was drawn again under another heading.
    await tick();
    if (document.activeElement === document.body) (card(c.id, ".move") ?? addButton)?.focus({ preventScroll: true });
  }

  $effect(() => {
    if (!menu) return;
    const { id, kind } = menu;
    return openLayer({ close: () => (menu = null), opener: () => card(id, "." + kind) });
  });
  function toggle(id: string, kind: "move" | "more") {
    menu = menu?.id === id && menu.kind === kind ? null : { id, kind };
  }
  function dismiss(e: Event) {
    if (menu && e.target instanceof Element && !e.target.closest(".menu")) menu = null;
  }

  async function add() {
    if (!title.trim()) return;
    await run(() => api.parkedAdd(project.id, title.trim(), detail.trim()));
    if (err) return;
    title = detail = "";
    if (tab === "missed") tab = "all";
    adding = false;
    await tick();
    addButton?.focus();
  }

  async function scan() {
    scanning = true;
    scanMsg = null;
    try {
      const n = await api.parkedScan(project.id);
      scanMsg = n ? `Found ${n} new side idea${n === 1 ? "" : "s"}.` : "Nothing new found.";
      cards = await api.parkedList(project.id);
    } catch (e) {
      err = String(e);
    } finally {
      scanning = false;
    }
  }

  function startEdit(c: Parked) {
    menu = null;
    editing = c.id;
    draft = { title: c.title, detail: c.detail };
  }
  async function saveEdit(c: Parked) {
    await run(() => api.parkedUpdate(c.id, draft.title.trim() || c.title, draft.detail, c.status));
    if (err) return;
    await closeEdit(c.id);
  }
  async function closeEdit(id: string) {
    editing = null;
    await tick();
    card(id, ".more")?.focus({ preventScroll: true });
  }
  async function remove(c: Parked) {
    if (!confirm(`Delete “${c.title}”? (Drop keeps it out of the way but recoverable.)`)) return;
    await run(() => api.parkedDelete(c.id));
  }

  /** Hand the idea to the coordinator and move it to Doing. */
  async function pickUp(c: Parked) {
    menu = null;
    await run(async () => {
      await api.projectChatSend(project.id, `Let's pick up this parked idea: **${c.title}**${c.detail ? `\n\n${c.detail}` : ""}\n\n(Parking lot card ${c.id}; move it with update_parked when it's done.)`);
      await api.parkedUpdate(c.id, c.title, c.detail, "doing");
    });
    if (!err) app.view = { kind: "project", id: project.id, section: "chat" };
  }

  /** Where it came from, or null when that conversation is known to be gone. */
  function sourceName(c: Parked): string | null {
    if (c.source_kind === "thread") {
      const t = (projects.threads[project.id] ?? []).find((t) => t.id === c.source_id);
      if (t) return `Thread ${t.number}: ${t.title}`;
      return threadIds && !threadIds.has(c.source_id!) ? null : "Project chat";
    }
    const groups = projects.groupChats[project.id];
    const g = groups?.find((g) => g.id === c.source_id);
    return g ? g.title.replace(/^.*?: /, "") || "Group chat" : groups ? null : "A chat";
  }
  function goSource(c: Parked) {
    if (!c.source_id) return;
    if (c.source_kind === "thread") {
      if ((projects.threads[project.id] ?? []).some((t) => t.id === c.source_id)) app.view = { kind: "thread", id: c.source_id, projectId: project.id };
      else app.view = { kind: "project", id: project.id, section: "chat" };
    } else app.view = { kind: "project", id: project.id, section: "group", chat: c.source_id };
  }
</script>

<svelte:window onpointerdown={dismiss} onfocusin={dismiss} />

{#snippet icon(path: string, size = 18)}
  <svg width={size} height={size} viewBox="0 0 24 24" aria-hidden="true"><path d={path} /></svg>
{/snippet}

<div class="lot" bind:this={page}>
  <div class="column">
    <h1>Parking lot</h1>
    <div class="tabs" role="group" aria-label="Ideas to show">
      {#each TABS as [id, label] (id)}
        <button aria-pressed={tab === id} onclick={() => (tab = id)}>{label}</button>
      {/each}
    </div>
    <p class="muted intro">Side ideas and “later”s from your conversations.{app.settings?.parking_auto === false ? " Catching them automatically is off in Settings → Workers." : " Council catches some by itself."} Press “Park” on any message to add one.</p>
    {#if err}<div class="error-box" role="alert">{err}</div>{/if}
    <div class="scan">
      <button class="link" onclick={scan} disabled={scanning || !project.coordinator_account_id} title={project.coordinator_account_id ? "Read the project's recent conversations for side ideas now (a short model call on the coordinator's account)" : "Pick the coordinator's account first"}>{scanning ? "Looking…" : "Look for side ideas"}</button>
      <span class="muted" role="status">{scanMsg ?? ""}</span>
    </div>

    {#each COLS as c (c.id)}
      {@const rows = col(c.id)}
      <section aria-label={c.label}>
        <header>
          <h2>{c.label} · {rows.length}</h2>
          {#if c.id === "parked"}
            <button class="link" bind:this={addButton} aria-expanded={adding} onclick={() => (adding = !adding)}>{adding ? "Cancel" : "+ Add idea"}</button>
          {/if}
        </header>
        {#if c.id === "parked" && adding}
          <form class="idea" onsubmit={(e) => { e.preventDefault(); void add(); }}>
            <!-- svelte-ignore a11y_autofocus -->
            <input type="text" bind:value={title} placeholder="Park an idea…" aria-label="Idea" autofocus />
            <input type="text" bind:value={detail} placeholder="Why / context (optional)" aria-label="Context" />
            <div class="actions">
              <MicButton onText={(t) => (title ? (detail = joinText(detail, t)) : (title = t))} />
              <button class="primary" disabled={!title.trim()}>Park</button>
            </div>
          </form>
        {/if}
        {#each rows as k (k.id)}
          <article class="idea" data-card={k.id}>
            {#if editing === k.id}
              <input type="text" bind:value={draft.title} aria-label="Title" />
              <textarea rows="3" bind:value={draft.detail} aria-label="Context"></textarea>
              <div class="actions"><button class="ghost" onclick={() => closeEdit(k.id)}>Cancel</button><button class="primary" onclick={() => saveEdit(k)}>Save</button></div>
            {:else}
              <div class="kind">
                {@render icon("M9 17h6M10 21h4M8.5 14Q5 11.500 5 8.500a7 7 0 0 1 14 0Q19 11.500 15.500 14V17h-7z")}
                <span>{kind(k)}</span><small>{ago(k.created_at)}</small>
                <div class="menu">
                  <button class="link more" aria-label="More for {k.title}" aria-expanded={menu?.id === k.id && menu.kind === "more"} onclick={() => toggle(k.id, "more")}>···</button>
                  {#if menu?.id === k.id && menu.kind === "more"}
                    <div class="list">
                      <button onclick={() => startEdit(k)}>Edit</button>
                      {#if k.status !== "done" && k.status !== "doing" && project.coordinator_account_id}<button onclick={() => pickUp(k)} title="Hand it to the coordinator now">Pick up with coordinator</button>{/if}
                      <button onclick={() => move(k, "dropped")} title="Not doing it (kept under Dropped)">Drop</button>
                    </div>
                  {/if}
                </div>
              </div>
              <h3>{k.title}</h3>
              {#if k.detail}<p>{k.detail}</p>{/if}
              <footer>
                {#if !k.source_id}<span class="muted">Added directly</span>
                {:else if sourceName(k)}<button class="link" onclick={() => goSource(k)} title={sourceName(k)}>Original conversation {@render icon("M4 12h16M14 6l6 6-6 6")}</button>
                {:else}<span class="muted gone">{@render icon("M2.500 12a9.500 9.500 0 1 0 19 0a9.500 9.500 0 1 0-19 0M12 7v6M12 16.500v.1")} Original conversation unavailable</span>{/if}
                <div class="menu">
                  <button class="link move" aria-label="Move {k.title}" aria-expanded={menu?.id === k.id && menu.kind === "move"} onclick={() => toggle(k.id, "move")}>Move {@render icon("M6 9l6 6 6-6")}</button>
                  {#if menu?.id === k.id && menu.kind === "move"}
                    <div class="list">
                      {#each COLS.filter((to) => to.id !== k.status) as to (to.id)}<button onclick={() => move(k, to.id)}>{to.label}</button>{/each}
                    </div>
                  {/if}
                </div>
              </footer>
            {/if}
          </article>
        {:else}
          {#if c.id === "parked"}<p class="muted">{tab === "missed" ? "Nothing caught automatically." : "Nothing parked."}</p>{/if}
        {/each}
      </section>
    {/each}

    {#if dropped.length}
      <button class="link" aria-expanded={showDropped} onclick={() => (showDropped = !showDropped)}>{showDropped ? "Hide" : "Show"} dropped · {dropped.length}</button>
      {#if showDropped}
        <ul aria-label="Dropped">
          {#each dropped as k (k.id)}
            <li><span>{k.title}</span><button class="ghost" onclick={() => move(k, "parked")}>Restore</button><button class="ghost danger" onclick={() => remove(k)}>Delete</button></li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>
</div>

<style>
  .lot { height: 100%; overflow: auto; container-type: inline-size; font-size: var(--text-size, 15px); }
  .column { max-width: 834px; margin: 0 auto; padding: 28px 32px 60px; overflow-wrap: anywhere; }
  h1 { font-size: 2em; line-height: 1.3; font-weight: 680; margin: 0 0 14px; }
  h2 { font-size: .8em; letter-spacing: .1em; text-transform: uppercase; color: var(--accent); font-weight: 700; margin: 0; }
  h3 { font-size: 1.2em; font-weight: 650; margin: 8px 0 4px; line-height: 1.4; }
  p { margin: 0; white-space: pre-wrap; }
  .tabs { display: flex; flex-wrap: wrap; gap: 0 26px; border-bottom: 1px solid var(--border); }
  .tabs button { background: none; border: none; border-radius: 0; padding: 0; min-height: 44px; font-weight: 600; }
  .tabs button[aria-pressed="true"] { color: var(--accent); box-shadow: 0 3px var(--accent); }
  .intro { margin: 18px 0 0; font-size: .9em; }
  .error-box { margin-top: 12px; }
  .scan { display: flex; align-items: center; flex-wrap: wrap; gap: 0 14px; font-size: .9em; }
  section { margin: 14px 0 26px; }
  header { display: flex; align-items: center; justify-content: space-between; min-height: 44px; }
  .idea { display: block; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; padding: 16px 24px 10px; margin-bottom: 18px; }
  .idea input, .idea textarea { margin: 6px 0; min-height: 40px; }
  .actions { display: flex; justify-content: flex-end; gap: 8px; padding: 6px 0; }
  .kind { display: flex; align-items: center; gap: 10px; color: var(--accent); font-size: .92em; font-weight: 600; }
  .kind > span { min-width: 0; }
  small { color: var(--muted); font-weight: 400; }
  footer { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 0 16px; border-top: 1px solid var(--border); margin-top: 16px; padding-top: 6px; }
  .link { display: inline-flex; align-items: center; gap: 8px; min-height: 40px; background: none; border: none; color: var(--accent); font-weight: 600; font-size: .95em; padding: 0 6px; margin-inline: -6px; }
  .gone { display: inline-flex; align-items: center; gap: 10px; font-size: .92em; }
  svg { flex: none; fill: none; stroke: currentColor; stroke-width: 1.8; stroke-linecap: round; stroke-linejoin: round; }
  .menu { position: relative; margin-left: auto; }
  .more { letter-spacing: .1em; }
  .list { position: absolute; right: 0; top: 100%; z-index: 3; min-width: 150px; width: max-content; max-width: 70cqw; padding: 5px; background: var(--surface); border: 1px solid var(--border); border-radius: 10px; box-shadow: 0 6px 20px #0003; }
  .list button { display: block; width: 100%; text-align: left; border: none; background: none; min-height: 40px; color: var(--text); font-weight: 500; }
  .list button:hover { background: var(--hover); }
  ul { list-style: none; padding: 0; margin: 4px 0; }
  li { display: flex; align-items: center; gap: 6px; }
  li span { flex: 1; min-width: 0; color: var(--muted); text-decoration: line-through; }
  @container (max-width: 620px) {
    .column { padding: 18px 17px 40px; }
    h1 { font-size: 1.75em; }
    .tabs { gap: 0 16px; font-size: .93em; }
    .idea { padding: 14px 16px 8px; }
  }
</style>
