<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  // A project's parking lot: side ideas, tangents and "later"s from conversations, on a small board.
  // Each card moves with its Move menu and links back to where it came from.
  import { tick } from "svelte";
  import { app } from "../lib/state.svelte";
  import { madeIt } from "../lib/assistant.svelte";
  import { projects } from "../lib/projects.svelte";
  import { api, type ParkStatus, type Parked, type Project } from "../lib/api.svelte";
  import { ask } from "../lib/ask";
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
  const TABS = [["mine", "My ideas"], ["missed", "Possibly missed"], ["coordinator", "Coordinator"], ["other", "Workers and reviews"], ["all", "All"]] as const;
  const DAY = 86_400_000;
  /** A board can hold thousands of cards, so each list draws this many and offers more. */
  const PAGE = 50;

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
  let query = $state("");
  /** Only ideas added more than this many days ago. */
  let olderThan = $state(0);
  let limits = $state<Record<string, number>>({});
  let selecting = $state(false);
  let picked = $state.raw<ReadonlySet<string>>(new Set());
  let bulkMenu = $state(false);
  let busy = $state(false);
  let selectButton = $state<HTMLButtonElement>();
  /** What the last bulk change did, and where its cards were before. */
  let last = $state.raw<{ text: string; to?: ParkStatus; undo: Map<ParkStatus, string[]> } | null>(null);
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
    : c.by_label === "You" || c.by_label === app.settings?.user_name ? "mine"
    : c.by_label === "Coordinator" ? "coordinator" : "other";
  const kind = (c: Parked) => ({ mine: "My idea", missed: "Possibly missed", coordinator: "From Coordinator", other: `From ${c.by_label}` })[origin(c)];
  const words = $derived(query.toLowerCase().split(/\s+/).filter(Boolean));
  const filtered = $derived(words.length > 0 || olderThan > 0 || tab !== "all");
  const shown = $derived.by(() => {
    const before = olderThan ? Date.now() - olderThan * DAY : Infinity;
    return cards.filter((c) => {
      if (tab !== "all" && origin(c) !== tab || c.created_at >= before) return false;
      const text = words.length ? `${c.title}\n${c.detail}\n${c.by_label}`.toLowerCase() : "";
      return words.every((w) => text.includes(w));
    });
  });
  /** How many open ideas each tab holds, so it shows where a crowded board comes from. */
  const open = $derived.by(() => {
    const n: Record<string, number> = { all: 0 };
    for (const c of cards) if (c.status === "parked" || c.status === "next") {
      n.all++;
      n[origin(c)] = (n[origin(c)] ?? 0) + 1;
    }
    return n;
  });
  const col = (s: ParkStatus) => shown.filter((c) => c.status === s);
  const dropped = $derived(shown.filter((c) => c.status === "dropped"));
  // Bulk actions only ever touch ideas that match the filters now and aren't folded away.
  const pickable = $derived(shown.filter((c) => showDropped || c.status !== "dropped"));
  const chosen = $derived(pickable.filter((c) => picked.has(c.id)));
  const ideas = (n: number) => `${n.toLocaleString()} idea${n === 1 ? "" : "s"}`;
  $effect(() => {
    void [tab, query, olderThan];
    limits = {};
  });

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
    if (!(e.target instanceof Element) || e.target.closest(".menu")) return;
    menu = null;
    bulkMenu = false;
  }

  function pick(list: Parked[], on: boolean) {
    const next = new Set(picked);
    for (const c of list) on ? next.add(c.id) : next.delete(c.id);
    picked = next;
  }
  function stopSelecting() {
    selecting = bulkMenu = false;
    picked = new Set();
  }
  $effect(() => {
    if (selecting) return openLayer({ close: stopSelecting, opener: () => selectButton ?? null });
  });
  $effect(() => {
    if (bulkMenu) return openLayer({ close: () => (bulkMenu = false), opener: () => page.querySelector<HTMLElement>(".bulk .move") });
  });

  /** `f` returns what to report, which waits until the board shows the change. */
  async function bulk(f: () => Promise<typeof last>) {
    bulkMenu = false;
    busy = true;
    let done: typeof last | undefined;
    await run(async () => (done = await f()));
    busy = false;
    if (done === undefined) return;
    last = done;
    picked = new Set();
  }
  async function moveChosen(to: ParkStatus) {
    const list = chosen.filter((c) => c.status !== to);
    if (!list.length) return void (bulkMenu = false);
    const undo = new Map<ParkStatus, string[]>();
    for (const c of list) undo.set(c.status, [...(undo.get(c.status) ?? []), c.id]);
    await bulk(async () => {
      const n = await api.parkedMoveMany(project.id, list.map((c) => c.id), to);
      return { text: to === "dropped" ? `Dropped ${ideas(n)}.` : `Moved ${ideas(n)} to ${COLS.find((c) => c.id === to)!.label}.`, to, undo };
    });
  }
  async function undoLast() {
    if (!last) return;
    const { to, undo } = last;
    await bulk(async () => {
      // An idea that has been moved again since then stays where it was put.
      const still = new Set((await api.parkedList(project.id)).filter((c) => c.status === to).map((c) => c.id));
      for (const [status, ids] of undo) await api.parkedMoveMany(project.id, ids.filter((id) => still.has(id)), status);
      return null;
    });
  }
  async function removeMany(list: Parked[]) {
    if (!list.length) return;
    const what = list.length === 1 ? `“${list[0].title}”` : ideas(list.length);
    if (!await ask(`Delete ${what} for good?`, { ok: "Delete", danger: true, detail: "This can't be undone. Drop keeps ideas out of the way, and you can restore them later." })) return;
    await bulk(async () => {
      const n = await api.parkedDeleteMany(project.id, list.map((c) => c.id));
      return { text: `Deleted ${ideas(n)}.`, undo: new Map() };
    });
  }

  async function add() {
    if (!title.trim()) return;
    await run(() => api.parkedAdd(project.id, title.trim(), detail.trim()));
    if (err) return;
    title = detail = "";
    // Show the new idea, whatever was being looked at.
    if (tab !== "mine") tab = "all";
    query = "";
    olderThan = 0;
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
    if (madeIt(c)) return "Assistant";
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
    if (madeIt(c)) { app.view = { kind: "assistant" }; return; }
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

{#snippet more(id: string, total: number)}
  {@const left = total - (limits[id] ?? PAGE)}
  {#if left > 0}<button class="link" onclick={() => (limits[id] = (limits[id] ?? PAGE) + PAGE)}>Show {Math.min(left, PAGE)} more of {left.toLocaleString()}</button>{/if}
{/snippet}

{#snippet all(rows: Parked[], label: string)}
  {@const n = rows.filter((c) => picked.has(c.id)).length}
  <label class="all"><input type="checkbox" checked={n === rows.length} indeterminate={n > 0 && n < rows.length} onchange={(e) => pick(rows, e.currentTarget.checked)} aria-label="Select all in {label}" /> All {rows.length.toLocaleString()}</label>
{/snippet}

<div class="lot" bind:this={page}>
  <div class="column">
    <h1>Parking lot</h1>
    <div class="tabs" role="group" aria-label="Ideas to show">
      {#each TABS as [id, label] (id)}
        <button aria-pressed={tab === id} onclick={() => (tab = id)}>{label}{#if open[id]} <small title="Open ideas (parked and next)">{open[id].toLocaleString()}</small>{/if}</button>
      {/each}
    </div>
    <p class="muted intro">Side ideas and “later”s from your conversations.{app.settings?.parking_auto === false ? " Catching them automatically is off in Settings → Workers." : " Council catches some by itself."} Press “Park” on any message to add one.</p>
    {#if err}<div class="error-box" role="alert">{err}</div>{/if}
    <div class="scan">
      <button class="link" onclick={scan} disabled={scanning || !project.coordinator_account_id} title={project.coordinator_account_id ? "Read the project's recent conversations for side ideas now (a short model call on the coordinator's account)" : "Pick the coordinator's account first"}>{scanning ? "Looking…" : "Look for side ideas"}</button>
      <span class="muted" role="status">{scanMsg ?? ""}</span>
    </div>
    <div class="find">
      <input type="search" bind:value={query} placeholder="Search ideas…" aria-label="Search ideas" />
      <select bind:value={olderThan} aria-label="Age">
        <option value={0}>Any age</option>
        <option value={7}>Older than a week</option>
        <option value={14}>Older than 2 weeks</option>
        <option value={30}>Older than a month</option>
        <option value={90}>Older than 3 months</option>
      </select>
      <button bind:this={selectButton} aria-pressed={selecting} disabled={!selecting && !cards.length} onclick={() => (selecting ? stopSelecting() : (selecting = true))}>{selecting ? "Done selecting" : "Select"}</button>
    </div>
    {#if filtered}<p class="muted count" role="status">{shown.length.toLocaleString()} of {ideas(cards.length)} match.</p>{/if}
    <div class="last" role="status">
      {#if last}<span>{last.text}</span>{#if last.undo.size}<button class="link" disabled={busy} onclick={undoLast}>Undo</button>{/if}{/if}
    </div>

    {#each COLS as c (c.id)}
      {@const rows = col(c.id)}
      <section aria-label={c.label}>
        <header>
          <h2>{c.label} · {rows.length}</h2>
          {#if selecting && rows.length}{@render all(rows, c.label)}{/if}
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
        {#each rows.slice(0, limits[c.id] ?? PAGE) as k (k.id)}
          <article class="idea" class:picked={selecting && picked.has(k.id)} data-card={k.id}>
            {#if editing === k.id}
              <input type="text" bind:value={draft.title} aria-label="Title" />
              <textarea rows="3" bind:value={draft.detail} aria-label="Context"></textarea>
              <div class="actions"><button class="ghost" onclick={() => closeEdit(k.id)}>Cancel</button><button class="primary" onclick={() => saveEdit(k)}>Save</button></div>
            {:else}
              <div class="kind">
                {#if selecting}<input type="checkbox" checked={picked.has(k.id)} onchange={(e) => pick([k], e.currentTarget.checked)} aria-label="Select {k.title}" />{/if}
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
          {#if c.id === "parked"}<p class="muted">{words.length || olderThan ? "Nothing here matches." : tab === "missed" ? "Nothing caught automatically." : "Nothing parked."}</p>{/if}
        {/each}
        {@render more(c.id, rows.length)}
      </section>
    {/each}

    {#if dropped.length}
      <button class="link" aria-expanded={showDropped} onclick={() => (showDropped = !showDropped)}>{showDropped ? "Hide" : "Show"} dropped · {dropped.length}</button>
      {#if showDropped}
        <div class="scan">
          {#if selecting}{@render all(dropped, "Dropped")}{/if}
          <button class="link danger" disabled={busy} onclick={() => removeMany(dropped)}>Delete {filtered ? "these" : "all"} {dropped.length.toLocaleString()} for good</button>
        </div>
        <ul aria-label="Dropped">
          {#each dropped.slice(0, limits.dropped ?? PAGE) as k (k.id)}
            <li>{#if selecting}<input type="checkbox" checked={picked.has(k.id)} onchange={(e) => pick([k], e.currentTarget.checked)} aria-label="Select {k.title}" />{/if}<span>{k.title}</span><button class="ghost" onclick={() => move(k, "parked")}>Restore</button><button class="ghost danger" onclick={() => removeMany([k])}>Delete</button></li>
          {/each}
        </ul>
        {@render more("dropped", dropped.length)}
      {/if}
    {/if}

    {#if selecting}
      <div class="bulk" role="group" aria-label="Selected ideas">
        <strong role="status">{chosen.length.toLocaleString()} selected</strong>
        {#if chosen.length < pickable.length}<button class="link" onclick={() => pick(pickable, true)}>Select all {pickable.length.toLocaleString()}{filtered ? " matching" : ""}</button>
        {:else if chosen.length}<button class="link" onclick={() => (picked = new Set())}>Clear</button>{/if}
        <div class="menu">
          <button class="move" aria-expanded={bulkMenu} disabled={busy || !chosen.length} onclick={() => (bulkMenu = !bulkMenu)}>Move to…</button>
          {#if bulkMenu}
            <div class="list">
              {#each COLS as to (to.id)}<button onclick={() => moveChosen(to.id)}>{to.label}</button>{/each}
            </div>
          {/if}
        </div>
        <button disabled={busy || !chosen.length} onclick={() => moveChosen("dropped")} title="Not doing them (kept under Dropped)">Drop</button>
        <button class="danger" disabled={busy || !chosen.length} onclick={() => removeMany(chosen)}>Delete</button>
      </div>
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
  .tabs small { margin-left: 4px; }
  .intro { margin: 18px 0 0; font-size: .9em; }
  .error-box { margin-top: 12px; }
  .scan { display: flex; align-items: center; flex-wrap: wrap; gap: 0 14px; font-size: .9em; }
  .find { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 6px; }
  .find input { flex: 1 1 200px; min-width: 0; padding: 6px 12px; font: inherit; color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: 8px; }
  .find select { width: auto; }
  .find > * { min-height: 40px; }
  .count { margin-top: 10px; font-size: .9em; }
  .last { display: flex; align-items: center; gap: 14px; font-size: .95em; }
  input[type="checkbox"] { flex: none; width: 20px; height: 20px; min-height: 0; margin: 0; accent-color: var(--accent); }
  .all { display: inline-flex; align-items: center; gap: 8px; min-height: 44px; margin: 0 auto 0 18px; color: var(--muted); cursor: pointer; }
  .scan .all { margin-left: 0; }
  .picked { border-color: var(--accent); }
  .bulk { position: sticky; bottom: 12px; z-index: 4; display: flex; align-items: center; flex-wrap: wrap; gap: 8px; margin-top: 18px; padding: 10px 16px; background: var(--surface); border: 1px solid var(--accent); border-radius: 14px; box-shadow: 0 6px 20px #0003; }
  .bulk button { min-height: 40px; }
  .bulk .list { top: auto; bottom: 100%; }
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
    .bulk { gap: 6px; padding: 8px 10px; }
    .bulk strong { flex: 1 0 50%; }
    .bulk .menu { margin-left: 0; }
    .bulk .list { right: auto; left: 0; }
  }
</style>
