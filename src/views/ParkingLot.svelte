<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  // A project's parking lot: side ideas, tangents and "later"s from conversations, on a small board.
  // Drag cards between columns (or use the arrows); each card links back to where it came from.
  import { app } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { api, type ParkStatus, type Parked, type Project } from "../lib/api.svelte";
  import { ago } from "../lib/knowledge";
  import MicButton from "../lib/MicButton.svelte";
  import { joinText } from "../lib/voice.svelte";

  let { project }: { project: Project } = $props();

  const COLS: { id: ParkStatus; label: string; hint: string }[] = [
    { id: "parked", label: "Parked", hint: "Caught, not looked at yet" },
    { id: "next", label: "Next", hint: "Worth doing soon" },
    { id: "doing", label: "Doing", hint: "Picked up" },
    { id: "done", label: "Done", hint: "" },
  ];
  const ORDER: ParkStatus[] = ["parked", "next", "doing", "done"];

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
  let dragId = $state<string | null>(null);
  let over = $state<ParkStatus | null>(null);

  $effect(() => {
    void projects.parkedTick;
    api.parkedList(project.id).then((c) => (cards = c)).catch((e) => (err = String(e)));
  });

  const col = (s: ParkStatus) => cards.filter((c) => c.status === s);
  const dropped = $derived(cards.filter((c) => c.status === "dropped"));

  async function run(f: () => Promise<unknown>) {
    err = null;
    try {
      await f();
      cards = await api.parkedList(project.id);
    } catch (e) {
      err = String(e);
    }
  }
  const move = (c: Parked, s: ParkStatus) => run(() => api.parkedUpdate(c.id, c.title, c.detail, s));
  const step = (c: Parked, d: 1 | -1) => {
    const i = ORDER.indexOf(c.status) + d;
    if (ORDER[i]) void move(c, ORDER[i]);
  };

  async function add() {
    if (!title.trim()) return;
    await run(() => api.parkedAdd(project.id, title.trim(), detail.trim()));
    title = detail = "";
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
    editing = c.id;
    draft = { title: c.title, detail: c.detail };
  }
  async function saveEdit(c: Parked) {
    await run(() => api.parkedUpdate(c.id, draft.title.trim() || c.title, draft.detail, c.status));
    editing = null;
  }
  async function remove(c: Parked) {
    if (!confirm(`Delete “${c.title}”? (Drop keeps it out of the way but recoverable.)`)) return;
    await run(() => api.parkedDelete(c.id));
  }

  /** Hand the idea to the coordinator and move it to Doing. */
  async function pickUp(c: Parked) {
    await run(async () => {
      await api.projectChatSend(project.id, `Let's pick up this parked idea: **${c.title}**${c.detail ? `\n\n${c.detail}` : ""}\n\n(Parking lot card ${c.id}; move it with update_parked when it's done.)`);
      await api.parkedUpdate(c.id, c.title, c.detail, "doing");
    });
    if (!err) app.view = { kind: "project", id: project.id, section: "chat" };
  }

  function sourceName(c: Parked): string | null {
    if (!c.source_id) return null;
    if (c.source_kind === "thread") {
      const t = (projects.threads[project.id] ?? []).find((t) => t.id === c.source_id);
      return t ? `Thread ${t.number}: ${t.title}` : "Project chat";
    }
    const g = (projects.groupChats[project.id] ?? []).find((g) => g.id === c.source_id);
    return g ? g.title.replace(/^.*?: /, "") || "Group chat" : "A chat";
  }
  function goSource(c: Parked) {
    if (!c.source_id) return;
    if (c.source_kind === "thread") {
      if ((projects.threads[project.id] ?? []).some((t) => t.id === c.source_id)) app.view = { kind: "thread", id: c.source_id, projectId: project.id };
      else app.view = { kind: "project", id: project.id, section: "chat" };
    } else app.view = { kind: "project", id: project.id, section: "group", chat: c.source_id };
  }

  function onDrop(s: ParkStatus) {
    const c = cards.find((x) => x.id === dragId);
    over = null;
    dragId = null;
    if (c && c.status !== s) void move(c, s);
  }
</script>

<div class="page wide pl">
  <div class="row top">
    <h1 class="grow">Parking lot</h1>
    {#if scanMsg}<span class="small muted">{scanMsg}</span>{/if}
    <button onclick={scan} disabled={scanning || !project.coordinator_account_id} title={project.coordinator_account_id ? "Read the project's recent conversations for side ideas now (a short model call on the coordinator's account)" : "Pick the coordinator's account first"}>{scanning ? "Looking…" : "Look for side ideas"}</button>
  </div>
  <p class="small muted">Side ideas, tangents and “later”s, so they don't get lost when a conversation moves on. Council catches them from the project chat, workers and group chats{app.settings?.parking_auto === false ? " (switched off in Settings → Workers)" : ""}; the coordinator and workers park them too, and you can add your own or press “Park” on any message. Drag cards between columns.</p>
  {#if err}<div class="error-box small">{err}</div>{/if}

  <form class="card add row" onsubmit={(e) => { e.preventDefault(); void add(); }}>
    <input class="grow" type="text" bind:value={title} placeholder="Park an idea…" aria-label="Idea" />
    <input class="grow det" type="text" bind:value={detail} placeholder="Why / context (optional)" aria-label="Context" />
    <MicButton onText={(t) => (title ? (detail = joinText(detail, t)) : (title = t))} />
    <button class="primary" disabled={!title.trim()}>Park</button>
  </form>

  <div class="board">
    {#each COLS as c (c.id)}
      <section
        class="col"
        class:over={over === c.id}
        ondragover={(e) => { e.preventDefault(); over = c.id; }}
        ondragleave={() => (over = over === c.id ? null : over)}
        ondrop={(e) => { e.preventDefault(); onDrop(c.id); }}
        aria-label={c.label}
      >
        <header class="row small"><strong class="grow">{c.label}</strong><span class="muted">{col(c.id).length}</span></header>
        {#if c.hint}<div class="small muted hint">{c.hint}</div>{/if}
        {#each col(c.id) as k (k.id)}
          <article class="card pcard" class:drag={dragId === k.id} draggable={editing !== k.id} ondragstart={() => (dragId = k.id)} ondragend={() => { dragId = null; over = null; }}>
            {#if editing === k.id}
              <input type="text" bind:value={draft.title} aria-label="Title" />
              <textarea rows="3" bind:value={draft.detail} aria-label="Context"></textarea>
              <div class="row small"><span class="grow"></span><button class="ghost" onclick={() => (editing = null)}>Cancel</button><button class="primary" onclick={() => saveEdit(k)}>Save</button></div>
            {:else}
              <button class="ghost t" onclick={() => startEdit(k)} title="Edit">{k.title}</button>
              {#if k.detail}<div class="small muted d">{k.detail}</div>{/if}
              <div class="row small meta">
                {#if sourceName(k)}<button class="ghost link" onclick={() => goSource(k)} title="Open where it came from">↩ {sourceName(k)}</button>{:else}<span class="muted">{k.by_label}</span>{/if}
                <span class="grow"></span><span class="muted">{ago(k.created_at)}</span>
              </div>
              <div class="row acts small">
                <button class="ghost" onclick={() => step(k, -1)} disabled={k.status === "parked"} aria-label="Move left">‹</button>
                <button class="ghost" onclick={() => step(k, 1)} disabled={k.status === "done"} aria-label="Move right">›</button>
                <span class="grow"></span>
                {#if k.status !== "done" && k.status !== "doing" && project.coordinator_account_id}<button class="ghost" onclick={() => pickUp(k)} title="Hand it to the coordinator now">Pick up</button>{/if}
                <button class="ghost" onclick={() => move(k, "dropped")} title="Not doing it (kept under Dropped)">Drop</button>
              </div>
            {/if}
          </article>
        {:else}
          <div class="small muted empty">{c.id === "parked" ? "Nothing parked." : "—"}</div>
        {/each}
      </section>
    {/each}
  </div>

  {#if dropped.length}
    <button class="ghost small" onclick={() => (showDropped = !showDropped)}>{showDropped ? "▾" : "▸"} Dropped ({dropped.length})</button>
    {#if showDropped}
      <div class="dropped">
        {#each dropped as k (k.id)}
          <div class="row small"><span class="grow strike">{k.title}</span><button class="ghost" onclick={() => move(k, "parked")}>Restore</button><button class="ghost danger" onclick={() => remove(k)}>Delete</button></div>
        {/each}
      </div>
    {/if}
  {/if}
</div>

<style>
  .pl { max-width: none; display: flex; flex-direction: column; gap: 10px; }
  .top { padding-right: 36px; gap: 10px; }
  .top h1 { margin: 0; }
  .add { padding: 8px; gap: 8px; flex-wrap: wrap; }
  .add input { min-width: 180px; }
  .det { flex: 2; }
  .board { display: grid; grid-template-columns: repeat(4, minmax(210px, 1fr)); gap: 10px; align-items: start; overflow-x: auto; padding-bottom: 6px; }
  .col { background: color-mix(in srgb, var(--hover) 60%, transparent); border: 1px dashed transparent; border-radius: var(--radius); padding: 8px; display: flex; flex-direction: column; gap: 8px; min-height: 120px; }
  .col.over { border-color: var(--accent); background: color-mix(in srgb, var(--accent) 8%, transparent); }
  .hint { margin-top: -6px; }
  .pcard { padding: 8px 10px; display: flex; flex-direction: column; gap: 4px; cursor: grab; }
  .pcard.drag { opacity: 0.5; }
  .t { text-align: left; padding: 0; font-weight: 600; line-height: 1.3; white-space: normal; }
  .d { line-height: 1.4; overflow: hidden; display: -webkit-box; -webkit-line-clamp: 3; line-clamp: 3; -webkit-box-orient: vertical; }
  .meta { gap: 6px; }
  .link { color: var(--accent); padding: 0; text-align: left; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; max-width: 70%; }
  .acts { gap: 2px; opacity: 0.55; }
  .pcard:hover .acts, .pcard:focus-within .acts { opacity: 1; }
  .acts button { padding: 1px 6px; }
  .empty { padding: 6px 2px; }
  .dropped { display: flex; flex-direction: column; gap: 4px; max-width: 640px; }
  .strike { text-decoration: line-through; color: var(--muted); }
  .danger { color: var(--bad); }
  @media (hover: none) { .acts { opacity: 1; } }
</style>
