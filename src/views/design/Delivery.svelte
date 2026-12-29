<script lang="ts" module>
  import type { Evidence as Seen } from "../../lib/design/types";
  // What GitHub said last, so that coming back to this tab shows it at once. Gone when the window closes.
  const remembered = new Map<string, ReadonlyMap<string, Seen>>();
</script>
<script lang="ts">
  // The way from an idea to the players. A person's stage and what GitHub shows stay side by side, never mixed.
  import { onMount, tick, untrack } from "svelte";
  import { api, type Project } from "../../lib/api.svelte";
  import { buildSnapshot } from "../../lib/design/adapt";
  import { ACCESS, STAGES, STAGE_HELP, blank, change, chunks, itemsOf, mismatches, reason, since, staleness, subjectsOf, summary, type Item, type Subject } from "../../lib/design/delivery";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { Evidence, Stage, StageData } from "../../lib/design/types";
  import DeliveryItem from "./DeliveryItem.svelte";

  let { studio, project }: { studio: Studio; project: Project } = $props();
  type Show = "all" | "review" | "blocked" | "stale" | "mismatch";
  const SHOWS: [Show, string][] = [["all", "Everything"], ["review", "Waiting for review"], ["blocked", "Blocked"], ["stale", "Worth another look"], ["mismatch", "Doesn't match GitHub"]];
  const PAGE = 20;

  // svelte-ignore state_referenced_locally
  const saved = studio.recall<{ view: "board" | "list"; show: Show; q: string }>("delivery", { view: "board", show: "all", q: "" });
  let view = $state(saved.view), show = $state(saved.show), q = $state(saved.q);
  $effect(() => studio.remember("delivery", { view, show, q }));

  const snapshot = $derived(studio.snapshot);
  const subjects = $derived(snapshot ? subjectsOf(snapshot) : new Map<string, Subject>());
  const open = $derived(studio.place.subject ?? null);
  const items = $derived(snapshot ? itemsOf(snapshot, studio.entries("stage"), subjects) : []);

  // ---- the versions that stages were written for, to tell whether an item changed since
  let before = $state.raw<ReadonlyMap<string, { label: string; subjects: Map<string, Subject> }>>(new Map());
  const tried = new Set<string>();
  $effect(() => {
    const current = snapshot?.revision;
    const wanted = new Set(items.flatMap(i => i.entry && i.entry.revision !== current ? [i.entry.revision] : []));
    const stored = studio.state.revisions.filter(r => wanted.has(r.id) && !tried.has(r.id)).slice(0, 3);
    for (const r of stored) {
      tried.add(r.id);
      buildSnapshot(studio.projectId, r.id, r.label).then(s => { before = new Map(before).set(r.id, { label: r.label, subjects: subjectsOf(s) }); }, () => { /* It stays "not known". */ });
    }
  });

  // ---- GitHub
  const key = $derived(project.id + " " + (project.github_repo ?? ""));
  // svelte-ignore state_referenced_locally
  let known = $state.raw<ReadonlyMap<string, Evidence>>(remembered.get(key) ?? new Map());
  let checking = $state(0);
  let problem = $state("");
  const asked = new Set<string>();
  async function check(urls: string[], refresh = false) {
    const list = [...new Set(urls)].filter(u => refresh || !asked.has(u));
    if (!list.length) return;
    for (const u of list) asked.add(u);
    checking++;
    problem = "";
    try {
      for (const part of chunks(list, 50)) {
        const got = await api.designEvidence(project.id, part, refresh);
        known = new Map([...known, ...got.map(e => [e.url, e] as const)]);
        remembered.set(key, known);
      }
    } catch (e) {
      problem = String(e);
    } finally { checking--; }
  }

  // ---- rows
  const look = (item: Item) => {
    const b = item.entry && before.get(item.entry.revision);
    const old = staleness(item, snapshot?.revision ?? "", subjects.get(item.id), b && { subject: b.subjects.get(item.id), label: b.label });
    return { item, old, github: summary(item.links, known), notes: mismatches(item.stage, item.links, known) };
  };
  const rows = $derived(items.map(look));
  const shown = $derived.by(() => {
    const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
    return rows.filter(r => (show === "all" || (show === "review" && r.item.review) || (show === "blocked" && r.item.blocked) || (show === "stale" && r.old?.stale) || (show === "mismatch" && r.notes.some(n => n.sure)))
      && words.every(w => (r.item.title + " " + r.item.kind + " " + r.item.id).toLowerCase().includes(w)));
  });
  let more = $state<Record<string, number>>({});
  const limit = (column: string) => PAGE * (1 + (more[column] ?? 0));
  const columns = $derived([null, ...STAGES].map(stage => {
    const all = shown.filter(r => r.item.stage === stage), id = stage ?? "none";
    return { stage, id, all, list: all.slice(0, limit(id)) };
  }));
  const listed = $derived(shown.slice(0, limit("list")));
  const opened = $derived(snapshot && open ? look(itemsOf(snapshot, studio.entries("stage", open), subjects, open).find(i => i.id === open)!) : null);
  // Only what is on the page is asked about, and only once. Refresh asks again.
  // Looking for what doesn't match needs more than the page: everything, up to a bound.
  const CHECK_ALL = 200;
  const every = $derived([...new Set(items.flatMap(i => i.links.map(l => l.url)))]);
  const links = $derived(opened ? opened.item.links.map(l => l.url) : show === "mismatch" ? every.slice(0, CHECK_ALL)
    : (view === "list" ? listed : columns.flatMap(c => c.list)).flatMap(r => r.item.links.map(l => l.url)));
  $effect(() => { const urls = links; untrack(() => void check(urls)); });

  const read = $derived(links.flatMap(u => known.get(u) ?? []));
  const trouble = $derived(problem ? `GitHub couldn't be asked: ${problem}` : links.length && !project.github_repo && read.every(e => e.access !== "ok") ? "This project has no GitHub repository in its settings, so only your own stages are shown."
    : read.length && read.every(e => e.access === "offline" || e.access === "limited" || e.access === "denied") ? (read.every(blank) ? reason(read[0]) : ACCESS[read[0].access] + " Earlier answers are shown.") : "");
  let clock = $state(Date.now());
  onMount(() => { const t = setInterval(() => (clock = Date.now()), 60_000); return () => clearInterval(t); });
  const oldest = $derived(read.length ? Math.min(...read.map(e => e.checkedAt)) : 0);

  // ---- what a person changes
  let saving = $state(false), failed = $state("");
  async function write(item: Item, part: Partial<StageData>) {
    if (saving) return;
    saving = true;
    failed = "";
    try { await studio.save("stage", item.id, change(item.entry?.data, part), item.entry?.id); }
    catch (e) { failed = `This wasn't saved: ${e}`; }
    finally { saving = false; }
  }
  async function forget(item: Item) {
    if (!item.entry || saving) return;
    saving = true;
    failed = "";
    try { await studio.remove(item.entry.id); } catch (e) { failed = `This wasn't removed: ${e}`; } finally { saving = false; }
  }
  let dragged = $state<string | null>(null), over = $state<string | null>(null);
  function drop(e: DragEvent, stage: Stage | null) {
    e.preventDefault();
    const item = items.find(i => i.id === dragged);
    dragged = over = null;
    if (item && stage && item.stage !== stage) void write(item, { stage });
  }

  // On a phone the whole page scrolls, so an opened design would start in its middle.
  let root = $state<HTMLElement>();
  $effect(() => { if (open) root?.scrollIntoView?.({ block: "start" }); });

  // ---- finding a design that isn't here yet
  let adding = $state(false), wanted = $state(""), field = $state<HTMLInputElement>();
  const here = $derived(new Set(items.map(i => i.id)));
  const found = $derived.by(() => {
    const w = wanted.trim().toLowerCase();
    if (!adding || !w) return [];
    const out: Subject[] = [];
    for (const s of subjects.values()) if (!here.has(s.id) && s.title.toLowerCase().includes(w)) out.push(s);
    return out.sort((a, b) => +b.title.toLowerCase().startsWith(w) - +a.title.toLowerCase().startsWith(w) || a.title.localeCompare(b.title)).slice(0, 8);
  });
  async function add() { adding = !adding; wanted = ""; await tick(); field?.focus(); }
  const go = (id: string) => { adding = false; studio.go({ tab: "delivery", subject: id }); };
  const kind = (s: Subject) => "kind" in s ? s.kind : "nodes" in s ? "quest" : "page";
</script>

{#snippet refresh()}
  <div class="fresh">
    <span class="muted" role="status">{checking ? "Asking GitHub…" : oldest ? `GitHub checked ${since(oldest, clock)}` : ""}</span>
    <button disabled={!!checking || !links.length} onclick={() => check(links, true)}>Refresh</button>
  </div>
{/snippet}

{#snippet flags(r: ReturnType<typeof look>)}
  {#if r.item.blocked}<span class="flag bad">Blocked: {r.item.blocked}</span>{/if}
  {#if r.item.review}<span class="flag">Waiting for review</span>{/if}
  {#if r.old?.stale}<span class="flag warn">Worth another look. {r.old.why}</span>{/if}
{/snippet}
{#snippet github(r: ReturnType<typeof look>)}
  {@const note = r.notes.find(n => n.sure && !n.text.startsWith(r.github.value))}
  <span class:unsure={!r.github.known}>{r.github.value}</span>
  {#if note}<span class="flag warn">{note.text}</span>{/if}
{/snippet}

<div class="delivery" bind:this={root}>
  {#if failed}<p class="error-box" role="alert">{failed}</p>{/if}
  {#if opened}
    <div class="bar">
      <button class="ghost back" onclick={() => studio.go({ tab: "delivery" })}>← All designs</button>
      {@render refresh()}
    </div>
    {#if trouble}<p class="trouble">{trouble}</p>{/if}
    {#key opened.item.id}
      <DeliveryItem {studio} {project} item={opened.item} old={opened.old} notes={opened.notes} {known} checking={!!checking} {saving} {clock}
        onwrite={part => write(opened.item, part)} onforget={() => forget(opened.item)} />
    {/key}
  {:else}
    <div class="intro">
      <div>
        <h2>From idea to players</h2>
        <p>You set the stage. GitHub's own state stands beside it, so you can see where the two don't agree.</p>
      </div>
      {@render refresh()}
    </div>
    <div class="bar tools">
      <div class="views" role="group" aria-label="View">
        <button aria-pressed={view === "board"} onclick={() => (view = "board")}>Board</button>
        <button aria-pressed={view === "list"} onclick={() => (view = "list")}>List</button>
      </div>
      <select bind:value={show} aria-label="Which designs to show">{#each SHOWS as [id, name]}<option value={id}>{name}</option>{/each}</select>
      {#if items.length > 8 || q}<input type="text" class="find" bind:value={q} placeholder="Find in this list" aria-label="Find in this list" />{/if}
      <button class="add" aria-expanded={adding} onclick={add}>Add a design</button>
    </div>
    {#if adding}
      <div class="adder">
        <label for="delivery-add">Which design do you want to follow?</label>
        <input id="delivery-add" type="text" bind:this={field} bind:value={wanted} placeholder="Type part of its name" onkeydown={e => { if (e.key === "Escape") adding = false; }} />
        {#if found.length}
          <ul>{#each found as s (s.id)}<li><button class="ghost" onclick={() => go(s.id)}><strong>{s.title}</strong> <span class="muted">{kind(s)}</span></button></li>{/each}</ul>
        {:else if wanted.trim()}<p class="muted">Nothing else has that in its name.</p>{/if}
      </div>
    {/if}
    {#if trouble}<p class="trouble">{trouble}</p>{/if}
    {#if show === "mismatch" && every.length > CHECK_ALL}<p class="trouble">Only the first {CHECK_ALL} of {every.length} GitHub links were checked for this.</p>{/if}

    {#if !items.length}
      <div class="nothing">
        <h3>Nothing is on its way yet</h3>
        <p>These files link no design to GitHub, and nobody has set a stage. Use “Add a design” to follow the first one.</p>
      </div>
    {:else if !shown.length}
      <div class="nothing"><p>Nothing matches.</p><button onclick={() => { q = ""; show = "all"; }}>Show everything</button></div>
    {:else if view === "board"}
      {@const loose = columns[0]}
      {#if loose.all.length}
        <section class="loose" aria-labelledby="stage-none">
          <h3 id="stage-none">No stage yet</h3>
          <p class="muted">Linked to GitHub in the files. Open one to say where it stands.</p>
          <div class="cards">{#each loose.list as r (r.item.id)}{@render card(r)}{/each}</div>
          {@render rest(loose)}
        </section>
      {/if}
      <div class="board">
        {#each columns.slice(1) as c (c.id)}
          <section class="column" class:over={over === c.id} class:bare={!c.all.length} aria-labelledby="stage-{c.id}" role="group"
            ondragover={e => { if (dragged) { e.preventDefault(); over = c.id; } }} ondragleave={() => { if (over === c.id) over = null; }} ondrop={e => drop(e, c.stage)}>
            <h3 id="stage-{c.id}">{c.id}<span class="count">{c.all.length || ""}</span></h3>
            <p class="help">{STAGE_HELP[c.stage!]}</p>
            <div class="cards">
              {#each c.list as r (r.item.id)}{@render card(r)}{:else}<p class="none">Nothing here</p>{/each}
            </div>
            {@render rest(c)}
          </section>
        {/each}
      </div>
    {:else}
      <div class="list">
        <div class="head" aria-hidden="true"><span>Design</span><span>You say</span><span>GitHub shows</span></div>
        <ul>
          {#each listed as r (r.item.id)}
            <li><button onclick={() => go(r.item.id)}>
              <span class="what"><strong>{r.item.title}</strong>{#if r.item.kind}<small>{r.item.kind}</small>{/if}</span>
              <span class="cell"><small class="who">You say</small><span class:unsure={!r.item.stage}>{r.item.stage ?? "No stage yet"}</span>{@render flags(r)}</span>
              <span class="cell"><small class="who">GitHub shows</small>{@render github(r)}</span>
            </button></li>
          {/each}
        </ul>
      </div>
      {@render rest({ id: "list", all: shown, list: listed })}
    {/if}
  {/if}
</div>

{#snippet card(r: ReturnType<typeof look>)}
  <button class="item" class:dragged={dragged === r.item.id} draggable="true" ondragstart={e => { dragged = r.item.id; e.dataTransfer?.setData("text/plain", r.item.title); }} ondragend={() => (dragged = over = null)} onclick={() => go(r.item.id)}>
    <span class="what"><strong>{r.item.title}</strong>{#if r.item.kind}<small>{r.item.kind}</small>{/if}</span>
    {@render flags(r)}
    <span class="git"><small>GitHub shows</small>{@render github(r)}</span>
  </button>
{/snippet}
{#snippet rest(c: { id: string; all: unknown[]; list: unknown[] })}
  {#if c.all.length > c.list.length}<button class="ghost more" onclick={() => (more[c.id] = (more[c.id] ?? 0) + 1)}>Show {Math.min(PAGE, c.all.length - c.list.length)} more of {c.all.length - c.list.length}</button>{/if}
{/snippet}

<style>
  .delivery { container-type: inline-size; font-size: 15px; line-height: 1.6; max-width: 1500px; margin: 0 auto; scroll-margin-top: 16px; }
  .intro, .bar { display: flex; align-items: center; gap: 10px 14px; flex-wrap: wrap; }
  .intro > div:first-child { flex: 1 1 340px; }
  .intro h2 { font-size: 24px; margin: 0; line-height: 1.3; }
  .intro p { margin: 4px 0 0; color: var(--muted); max-width: 62ch; }
  .bar { justify-content: space-between; }
  .back { margin-left: -12px; }
  button, select, input[type="text"] { min-height: 38px; border-radius: 10px; }
  .fresh { display: flex; align-items: center; gap: 12px; font-size: 14px; white-space: nowrap; }
  .tools { justify-content: flex-start; margin: 18px 0 22px; }
  .views { display: flex; border: 1px solid var(--border); border-radius: 12px; overflow: hidden; background: var(--surface); }
  .views button { border: none; border-radius: 0; background: none; padding: 0 16px; }
  .views button:focus-visible { outline-offset: -3px; }
  .views button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .tools select { width: auto; max-width: 220px; }
  .find { flex: 1 1 160px; max-width: 280px; }
  .add { margin-left: auto; }
  .adder { margin: -8px 0 24px; padding: 18px 20px; border-radius: 14px; background: var(--surface); border: 1px solid var(--border); display: grid; gap: 8px; }
  .adder label { font-weight: 600; }
  .adder input { max-width: 420px; }
  .adder ul { list-style: none; margin: 0; padding: 0; }
  .adder li button { width: 100%; text-align: left; }
  .adder p { margin: 0; }
  .trouble { margin: 0 0 20px; padding: 10px 16px; border-radius: 10px; background: var(--code-bg); color: var(--muted); }
  .bar + .trouble { margin-top: 12px; }
  .nothing { max-width: 56ch; margin: 8vh auto; text-align: center; color: var(--muted); }
  h3 { font-size: 16px; margin: 0; font-weight: 650; color: var(--text); }

  .board { display: grid; grid-template-columns: repeat(5, minmax(0, 1fr)); gap: 12px; align-items: stretch; }
  .column { min-width: 0; padding: 14px 12px 18px; border-radius: 16px; background: var(--sidebar); border: 1px solid transparent; }
  .column.over { border-color: var(--accent); background: var(--selected); }
  .column h3 { display: flex; justify-content: space-between; padding: 0 4px; }
  .count { color: var(--muted); font-weight: 400; }
  .help { margin: 0 4px 14px; font-size: 13px; color: var(--muted); }
  .none { margin: 0 4px; font-size: 14px; color: var(--muted); }
  .cards { display: grid; gap: 10px; }
  .loose { margin-bottom: 26px; }
  .loose p { margin: 0 0 12px; }
  .loose .cards { grid-template-columns: repeat(auto-fill, minmax(230px, 1fr)); }
  .item { display: grid; gap: 8px; width: 100%; align-content: start; text-align: left; padding: 14px; border-radius: 12px; background: var(--surface); line-height: 1.45; }
  .item:hover:not(:disabled), .list button:hover:not(:disabled) { background: color-mix(in srgb, var(--selected) 45%, var(--surface)); }
  .item.dragged { opacity: 0.45; }
  .what strong { font-weight: 600; overflow-wrap: anywhere; }
  .what small { display: block; color: var(--muted); font-size: 13px; }
  .what small::first-letter { text-transform: uppercase; }
  .flag { display: block; font-size: 13.5px; overflow-wrap: anywhere; font-weight: 550; }
  .warn { color: var(--warn); }
  .bad { color: var(--bad); }
  .git { display: grid; gap: 3px; padding-top: 9px; border-top: 1px solid var(--border); font-size: 14px; overflow-wrap: anywhere; }
  .git > small, .who { color: var(--muted); font-size: 12.5px; }
  .unsure { color: var(--muted); font-style: italic; }
  .more { margin-top: 8px; }

  .list ul { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: 14px; overflow: hidden; background: var(--surface); }
  .list li + li { border-top: 1px solid var(--border); }
  .head, .list li button { display: grid; grid-template-columns: minmax(0, 1.1fr) minmax(0, 1fr) minmax(0, 1.4fr); gap: 20px; }
  .head { padding: 0 20px 8px; color: var(--muted); font-size: 13.5px; }
  .list li button { width: 100%; text-align: left; border: none; border-radius: 0; background: none; padding: 14px 20px; }
  .list li button:focus-visible { outline-offset: -3px; }
  .who { display: none; }

  @container (max-width: 880px) {
    /* The steps stand under each other, and one with nothing in it takes a single line. */
    .board { grid-template-columns: minmax(0, 1fr); gap: 14px; }
    .column { padding: 16px; }
    .column .cards { grid-template-columns: repeat(auto-fill, minmax(min(240px, 100%), 1fr)); }
    .column.bare { padding: 10px 16px; display: flex; align-items: baseline; justify-content: space-between; background: none; border-color: var(--border); }
    .column.bare .help { display: none; }
  }
  @container (max-width: 480px) {
    .head { display: none; }
    .list li button { grid-template-columns: minmax(0, 1fr); gap: 8px; padding: 16px; }
    .who { display: block; }
    .find { max-width: none; flex-basis: 100%; order: 3; }
    .tools select { flex: 1 1 0; min-width: 0; max-width: none; }
    .add { flex-basis: 100%; margin: 0; }
    .tools { gap: 10px; }
    .fresh { flex: 1; justify-content: space-between; }
    button, select, input[type="text"] { min-height: 44px; }
  }
</style>
