<script module lang="ts">
  interface PartForm { id?: string; title: string; kind: PartKind; summary: string; parent: string }
  const drafts = new Drafts<PartForm>();
</script>
<script lang="ts">
  // The design tree: the parts of the game as a list or as a map, with the cards and docs of each.
  import { tick, untrack } from "svelte";
  import { api, type Project } from "../../lib/api.svelte";
  import { Drafts } from "../../lib/design/drafts.svelte";
  import { PART_KINDS, fits, flat, found, laneName, treeOf, type Node, type PartChange, type PartKind, type Plan, type PlanCard } from "../../lib/design/plan";
  import { assistant } from "../../lib/assistant.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";

  let { plan, studio, project, busy, change, card, oncard, onpart, ondoc, onrows, start = null, open = $bindable(null) }: {
    /** The part to open first. */
    start?: { id: string } | null;
    /** The part at the side. */
    open?: string | null; plan: Plan; studio: Studio; project: Project; busy: boolean; change: (what: () => Promise<Plan>) => Promise<boolean>;
    /** The card whose details are open beside the tree. They take the place of the part's until they are closed.
        `onpart`: the reader opened another part or closed this one. */
    card: string | null; oncard: (c: PlanCard, from: HTMLElement) => void; onpart: () => void; ondoc: (id: string) => void; onrows: () => void;
  } = $props();
  // svelte-ignore state_referenced_locally
  const saved = studio.recall<{ as: "list" | "map"; closed: string[]; zoom: number }>("planModel", { as: "map", closed: [], zoom: 1 });
  let as = $state(saved.as), closed = $state(new Set(saved.closed)), zoom = $state(saved.zoom), q = $state("");
  $effect(() => studio.remember("planModel", { as, closed: [...closed], zoom }));

  const tree = $derived(treeOf(plan));
  const nodes = $derived(flat(tree));
  const hits = $derived(found(tree, q));
  const seen = (list: Node[]) => hits ? list.filter(n => hits.has(n.part.id)) : list;
  // While something is looked for, the branches that hold it are open.
  const shut = (n: Node) => !hits && closed.has(n.part.id);
  function toggle(id: string) { const next = new Set(closed); if (!next.delete(id)) next.add(id); closed = next; }
  const loose = $derived({ cards: plan.cards.filter(c => c.number && !nodes.some(n => n.part.id === c.part)), docs: plan.docs.filter(d => !nodes.some(n => n.part.id === d.part)) });

  // ---- one part, open at the side
  let writing = $state<string | null>(null), removing = $state(false);
  const current = $derived(nodes.find(n => n.part.id === open) ?? null);
  let side = $state<HTMLElement>();
  /** The part whose form is open, or `new`. */
  const keyOf = (id: string, of = project.id) => of + "/" + id;
  const form = $derived(writing === null ? null : drafts.get(keyOf(writing)));
  $effect(() => { const id = writing; if (id !== null) { const key = keyOf(id); return () => drafts.leave(key); } });
  function write(f: PartForm) { const id = f.id ?? "new"; if (!drafts.changed(keyOf(id))) drafts.start(keyOf(id), f); writing = id; }
  /** What was written about a part and not saved opens again with it. */
  const back = (id: string, of = project.id) => { writing = drafts.changed(keyOf(id, of)) ? id : null; };
  const aside = $derived(!plan.cards.some(c => c.id === card) && !!(form || current));
  function look(id: string) { onpart(); open = id; back(id); removing = false; void tick().then(() => side?.focus()); }
  function add(parent: string | null) { onpart(); removing = false; write({ title: "", kind: "System", summary: "", parent: parent ?? "" }); void tick().then(() => side?.querySelector("input")?.focus()); }
  $effect(() => {
    const id = start?.id;
    if (!id) return;
    untrack(() => {
      const n = nodes.find(n => n.part.id === id);
      if (!n) return;
      q = "";
      // Every branch above it has to be open for it to be seen.
      if (n.path.some(p => closed.has(p))) closed = new Set([...closed].filter(p => !n.path.includes(p)));
      // Not look(): a card that is open keeps its place beside the tree.
      open = id;
      back(id);
      removing = false;
      void tick().then(() => { side?.focus(); map?.querySelector(".node.open")?.scrollIntoView?.({ block: "center", inline: "center" }); });
    });
  });
  function edit(n: Node) { write({ id: n.part.id, title: n.part.title, kind: n.part.kind, summary: n.part.summary, parent: n.part.parent ?? "" }); }
  /** Closes the part without a word to the page around it. */
  export function leave() { writing = null; open = null; removing = false; }
  function shutSide() { onpart(); leave(); }
  async function save(e: SubmitEvent) {
    e.preventDefault();
    const held = form!, f = { ...held }, was = f.id ?? "new", before = new Set(plan.parts.map(p => p.id));
    const of = project.id;
    let after: Plan | undefined;
    if (!await change(async () => (after = await api.designPlanPartSave(of, { ...f } satisfies PartChange)))) return;
    // After the wait this page may show another project, or be gone. So neither `project` nor `plan` is read from here on.
    const made = f.id ?? after?.parts.find(p => !before.has(p.id))?.id ?? null;
    const own = drafts.saved(keyOf(was, of), held, f, keyOf(made ?? was, of), made ? { id: made } : {});
    // Something else may have been opened while it was saved.
    if (!own || writing !== was) return;
    open = made;
    if (made) back(made, of); else writing = null;
  }
  async function remove(n: Node) { if (await change(() => api.designPlanPartRemove(project.id, n.part.id))) shutSide(); }

  // ---- moving by dragging: a part into another, or a card or a doc into a part
  type Dragged = { kind: "part" | "doc"; id: string } | { kind: "card"; number: number };
  let dragged = $state<Dragged | null>(null), over = $state<string | null>(null);
  const takes = (id: string | null) => !!dragged && (dragged.kind !== "part" || fits(tree, dragged.id, id));
  // A part that refuses doesn't pass it on to the map, which would put it at the top.
  function hover(e: DragEvent, id: string | null) { e.stopPropagation(); over = takes(id) ? id ?? "top" : null; if (over) e.preventDefault(); }
  function drop(e: DragEvent, id: string | null) {
    e.preventDefault();
    e.stopPropagation();
    const d = dragged;
    const ok = takes(id);
    dragged = over = null;
    if (!d || !ok) return;
    if (d.kind === "part") { if ((nodes.find(n => n.part.id === d.id)?.part.parent ?? null) !== id) void change(() => api.designPlanPartSave(project.id, { id: d.id, parent: id ?? "" })); }
    else void change(() => api.designPlanFile(project.id, d.kind === "card" ? { number: d.number } : { doc: d.id }, id));
  }
  const grab = (d: Dragged, text: string) => (e: DragEvent) => { e.stopPropagation(); dragged = d; e.dataTransfer?.setData("text/plain", text); };
  const let_go = () => { dragged = over = null; };

  let asked = $state<"" | "now" | "done">(""), failed = $state("");
  async function arrange() {
    asked = "now";
    failed = "";
    try { await api.designPlanArrange(project.id); asked = "done"; assistant.show(); } catch (e) { asked = ""; failed = String(e); }
  }
  let map = $state<HTMLElement>();
  const size = (by: number) => { zoom = Math.round(Math.min(1.5, Math.max(0.5, zoom + by)) * 10) / 10; };
  function fit() {
    const inner = map?.firstElementChild as HTMLElement | null;
    if (!map || !inner) return;
    zoom = Math.min(1, Math.max(0.5, Math.floor((map.clientWidth - 32) / (inner.scrollWidth / zoom) * 10) / 10));
  }
</script>

<div class="tools">
  <div class="views" role="group" aria-label="Shape"><button aria-pressed={as === "map"} onclick={() => (as = "map")}>Map</button><button aria-pressed={as === "list"} onclick={() => (as = "list")}>List</button></div>
  <input type="text" bind:value={q} placeholder="Find a part, a card or a doc" aria-label="Find in the design" />
  {#if nodes.length}
    <button class="ghost" onclick={() => (closed = closed.size ? new Set() : new Set(nodes.filter(n => n.inner.length).map(n => n.part.id)))}>{closed.size ? "Open all" : "Close all"}</button>
    {#if as === "map"}<span class="zoom"><button class="ghost" aria-label="Smaller" disabled={zoom <= 0.5} onclick={() => size(-0.1)}>−</button><button class="ghost" onclick={fit} title="Fit to the page">{Math.round(zoom * 100)}%</button><button class="ghost" aria-label="Larger" disabled={zoom >= 1.5} onclick={() => size(0.1)}>+</button></span>{/if}
  {/if}
  <span class="grow"></span>
  {#if asked === "done"}<span class="ok" role="status">The assistant is on it. Its answer comes in its chat.</span>{:else}<button disabled={!!asked} onclick={arrange}>{nodes.length ? "Ask the assistant to tidy it" : "Ask the assistant to build it"}</button>{/if}
  <button onclick={() => add(null)}>{drafts.changed(keyOf("new")) && writing !== "new" ? "Go on with the new part" : "Add a part"}</button>
</div>
{#if failed}<p class="bad" role="alert">The assistant couldn't be asked: {failed}</p>{/if}

<div class="split" class:with={aside}>
  <div class="main">
    {#if !nodes.length}
      <div class="empty"><h2>No parts yet</h2><p>The design tree shows the game as a tree: its systems, places, characters and chapters, with the cards and docs that belong to each. Council can build it from your docs and cards, and keeps filing new ones.</p></div>
    {:else if hits && !hits.size}<p class="muted">Nothing matches.</p>
    {:else}
      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class={as} class:over={over === "top"} bind:this={map} ondragover={e => hover(e, null)} ondrop={e => drop(e, null)}>
        <div class="canvas" style:zoom={as === "map" ? zoom : 1}>{@render branch(seen(tree))}</div>
      </div>
    {/if}
    {#if (loose.cards.length || loose.docs.length) && !hits}
      <section class="loose"><h3>Not in a part yet</h3>
        <div>{#each loose.cards as c (c.id)}{@render work(c)}{/each}{#each loose.docs as d (d.id)}{@render paper(d)}{/each}</div></section>
    {/if}
  </div>
  {#if aside}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <aside bind:this={side} tabindex="-1" aria-label="Part" onkeydown={e => { if (e.key === "Escape") { e.stopPropagation(); shutSide(); } }}>
      {#if form}
        {@const own = form.id}
        <form onsubmit={save}>
          <h2>{own ? "Change this part" : "Add a part"}</h2>
          <label>Title<input type="text" bind:value={() => form?.title ?? "", v => { if (form) form.title = v; }} maxlength="120" /></label>
          <label>Kind<select bind:value={() => form?.kind ?? "System", v => { if (form) form.kind = v; }}>{#each PART_KINDS as k}<option>{k}</option>{/each}</select></label>
          <label>What it is for<textarea rows="4" bind:value={() => form?.summary ?? "", v => { if (form) form.summary = v; }} maxlength="2000"></textarea></label>
          <label>Inside<select bind:value={() => form?.parent ?? "", v => { if (form) form.parent = v; }}><option value="">Nothing, it is at the top</option>{#each nodes.filter(n => !own || fits(tree, own, n.part.id)) as n (n.part.id)}<option value={n.part.id}>{"\u2003".repeat(n.path.length)}{n.part.title}</option>{/each}</select></label>
          <div class="row"><button class="primary" disabled={busy || !form.title.trim()}>Save</button><button type="button" onclick={() => { drafts.drop(keyOf(writing!)); writing = null; }}>Cancel</button></div>
        </form>
      {:else if current}
        <div class="row"><span class="kind grow" data-kind={current.part.kind}>{current.part.kind}</span><button class="ghost" onclick={() => edit(current)}>Change</button><button class="ghost" onclick={shutSide}>Close</button></div>
        <h2>{current.part.title}</h2>
        <p class:muted={!current.part.summary}>{current.part.summary || "Nobody has written what this is for yet."}</p>
        {@render progress(current)}
        {#if current.docs.length}<h3>Design docs</h3><ul>{#each current.docs as d (d.id)}<li><button class="ghost line" onclick={() => ondoc(d.id)}><span>{d.title}</span><small class:warn={d.behind !== null}>{d.behind !== null ? "To be checked" : "Up to date"}</small></button></li>{/each}</ul>{/if}
        {#if current.cards.length}<h3>Cards</h3><ul>{#each current.cards as c (c.id)}<li><button class="ghost line" onclick={e => oncard(c, e.currentTarget)}><span>{c.title}</span><small>{laneName(c.lane)}</small></button></li>{/each}</ul>{/if}
        {#if current.inner.length}<h3>Inside it</h3><ul>{#each current.inner as n (n.part.id)}<li><button class="ghost line" onclick={() => look(n.part.id)}><span>{n.part.title}</span><small>{n.part.kind}</small></button></li>{/each}</ul>{/if}
        <div class="row wrap end"><button onclick={() => add(current.part.id)}>Add a part inside</button>{#if current.cards.length}<button onclick={onrows}>Show on the board</button>{/if}</div>
        {#if removing}<p>Its cards, docs and inner parts move up. The cards on GitHub stay as they are.</p><div class="row"><button class="danger" disabled={busy} onclick={() => remove(current)}>Remove it</button><button onclick={() => (removing = false)}>Keep it</button></div>
        {:else}<button class="ghost danger" onclick={() => (removing = true)}>Remove this part</button>{/if}
      {/if}
    </aside>
  {/if}
</div>

{#snippet branch(list: Node[])}
  <ul class="branch">
    {#each list as n (n.part.id)}
      {@const more = n.inner.length + n.cards.length + n.docs.length}
      <li>
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div class="node" class:open={open === n.part.id} class:over={over === n.part.id} class:dragged={dragged?.kind === "part" && dragged.id === n.part.id} data-kind={n.part.kind}
          draggable="true" ondragstart={grab({ kind: "part", id: n.part.id }, n.part.title)} ondragend={let_go} ondragover={e => hover(e, n.part.id)} ondragleave={() => { if (over === n.part.id) over = null; }} ondrop={e => drop(e, n.part.id)}>
          <button class="face" onclick={() => look(n.part.id)}><span class="kind" data-kind={n.part.kind}>{n.part.kind}</span><strong>{n.part.title}</strong>{@render progress(n)}</button>
          {#if more}<button class="fold" aria-expanded={!shut(n)} aria-label={(shut(n) ? "Open " : "Close ") + n.part.title} onclick={() => toggle(n.part.id)}>{shut(n) ? more : "−"}</button>{/if}
        </div>
        {#if more && !shut(n)}
          <div class="under">
            {#if n.cards.length || n.docs.length}<div class="leaves">{#each n.docs as d (d.id)}{@render paper(d)}{/each}{#each n.cards as c (c.id)}{@render work(c)}{/each}</div>{/if}
            {#if n.inner.length}{@render branch(seen(n.inner))}{/if}
          </div>
        {/if}
      </li>
    {/each}
  </ul>
{/snippet}
{#snippet work(c: PlanCard)}
  <button class="leaf {c.lane ?? ''}" class:selected={card === c.id} data-card={c.id} draggable={!!c.number} ondragstart={grab({ kind: "card", number: c.number ?? 0 }, c.title)} ondragend={let_go} onclick={e => oncard(c, e.currentTarget)}><i></i><span>{c.title}</span><small>{laneName(c.lane)}</small></button>
{/snippet}
{#snippet paper(d: Plan["docs"][number])}
  <button class="leaf doc" draggable="true" ondragstart={grab({ kind: "doc", id: d.id }, d.title)} ondragend={let_go} onclick={() => ondoc(d.id)}><i></i><span>{d.title}</span><small class:warn={d.behind !== null}>{d.behind !== null ? "Doc, to be checked" : "Doc"}</small></button>
{/snippet}
{#snippet progress(n: Node)}
  {#if n.total}<span class="progress" title="Completed cards, with everything inside it"><span class="track"><span style:width="{Math.round(n.done / n.total * 100)}%"></span></span><small>{n.done === n.total ? "✓ All" : Math.round(n.done / n.total * 100) + "% ·"} {n.done === n.total ? n.total : `${n.done} of ${n.total}`} completed</small></span>{/if}
{/snippet}

<style>
  button, select, input[type="text"] { min-height: 38px; border-radius: 10px; }
  .tools { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-bottom: 14px; }
  .tools input { flex: 0 1 260px; }
  .grow { flex: 1; }
  .views { display: flex; border: 1px solid var(--border); border-radius: 12px; overflow: hidden; background: var(--surface); }
  .views button { border: none; border-radius: 0; background: none; padding: 0 16px; }
  .views button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .views button:focus-visible { outline-offset: -3px; }
  .zoom { display: flex; }
  .zoom button { padding: 0 10px; min-width: 38px; }
  .ok { color: var(--ok); font-size: 14px; }
  .bad { color: var(--bad); }
  .warn { color: var(--warn) !important; }
  .split.with { display: grid; grid-template-columns: minmax(0, 1fr) 360px; gap: 16px; align-items: start; }
  .main { min-width: 0; }
  .empty { max-width: 60ch; margin: 6vh auto; text-align: center; color: var(--muted); }
  .empty h2 { color: var(--text); font-size: 20px; }

  .map, .list { padding: 20px; border: 1px solid transparent; border-radius: 16px; background: var(--sidebar); }
  .map { overflow: auto; }
  .map.over, .list.over { border-color: var(--accent); }
  .canvas { width: max-content; min-width: 100%; --link: color-mix(in srgb, var(--muted) 60%, transparent); }
  .list .canvas { width: auto; }
  .branch { list-style: none; margin: 0; padding: 0; }
  .node { position: relative; width: 236px; border: 1px solid var(--border); border-radius: 12px; background: var(--surface); --hue: var(--muted); }
  .node::before { content: ""; position: absolute; inset: 0 auto 0 0; width: 5px; border-radius: 12px 0 0 12px; background: var(--hue); }
  .node.open { border-color: var(--accent); }
  .node.over { border-color: var(--accent); background: var(--selected); }
  .node.dragged { opacity: 0.45; }
  [data-kind="System"] { --hue: var(--syn-title); }
  [data-kind="World"] { --hue: var(--kind-signoff); }
  [data-kind="Character"] { --hue: var(--claude); }
  [data-kind="Story"] { --hue: var(--kind-design); }
  [data-kind="Chapter"] { --hue: var(--warn); }
  [data-kind="Item"] { --hue: var(--bad); }
  .face { display: grid; gap: 2px; width: 100%; padding: 10px 38px 11px 17px; border: none; border-radius: 12px; background: none; text-align: left; line-height: 1.35; }
  .face strong { font-weight: 600; overflow-wrap: anywhere; }
  .kind { color: var(--hue, var(--muted)); font-size: 13px; font-weight: 600; }
  .fold { position: absolute; right: 8px; top: 8px; min-width: 26px; min-height: 26px; padding: 0 6px; border-radius: 13px; background: var(--bg); font-size: 13px; line-height: 1; }
  .progress { display: grid; gap: 3px; margin-top: 6px; color: var(--muted); }
  .progress small { white-space: nowrap; font-size: 12.5px; }
  .track { height: 7px; border-radius: 4px; overflow: hidden; background: color-mix(in srgb, var(--muted) 25%, transparent); }
  .track span { display: block; height: 100%; background: var(--ok); }
  .leaf { display: flex; align-items: baseline; gap: 8px; width: 236px; min-height: 32px; padding: 5px 11px; text-align: left; font-size: 14px; line-height: 1.35; }
  .leaf.selected { border-color: var(--accent); background: var(--selected); }
  .leaf span { flex: 1; overflow-wrap: anywhere; }
  .leaf small { color: var(--muted); font-size: 12.5px; text-align: right; }
  .leaf i { flex: none; width: 9px; height: 9px; border: 1.5px solid var(--muted); border-radius: 50%; }
  .leaf.progress { color: inherit; margin: 0; }
  .leaf.progress i { border-color: var(--accent); background: linear-gradient(90deg, var(--accent) 50%, transparent 50%); }
  .leaf.testing i { border-color: var(--warn); background: linear-gradient(90deg, var(--warn) 50%, transparent 50%); }
  .leaf.done i { border-color: var(--ok); background: var(--ok); }
  .leaf.doc i { height: 11px; border-radius: 2px; }
  .leaves { display: grid; gap: 6px; }

  /* The map grows to the right. Every branch hangs on one line from the part it is in. */
  .map .branch { display: grid; gap: 14px; }
  .map .branch li { display: flex; align-items: flex-start; }
  .map .under { position: relative; display: grid; gap: 14px; margin-left: 28px; padding-left: 28px; border-left: 2px solid var(--link); }
  .map .under::before { content: ""; position: absolute; left: -29px; top: 28px; width: 28px; border-top: 2px solid var(--link); }
  .map .under .node::after, .map .under .leaf::before { content: ""; position: absolute; left: -29px; top: 27px; width: 28px; border-top: 2px solid var(--link); }
  .map .leaf { position: relative; }
  .map .under .leaf::before { top: 16px; }

  .list .branch { display: grid; gap: 8px; }
  .list .node, .list .leaf { width: 100%; }
  .list .face { grid-template-columns: 90px minmax(0, 1fr) 190px; align-items: center; gap: 12px; padding-block: 8px; }
  .list .face .progress { margin: 0; gap: 2px; }
  .list .fold { top: 6px; }
  .list .under { display: grid; gap: 8px; margin: 8px 0 4px 18px; padding-left: 16px; border-left: 2px solid var(--link); }

  .loose { margin-top: 18px; }
  .loose h3 { margin: 0 0 8px; font-size: 15px; }
  .loose div { display: flex; flex-wrap: wrap; gap: 8px; }
  aside { position: sticky; top: 0; max-height: calc(100vh - 190px); overflow: auto; padding: 14px 18px 22px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); outline: none; }
  aside h2 { margin: 4px 0 6px; font-size: 19px; line-height: 1.35; overflow-wrap: anywhere; }
  aside h3 { margin: 18px 0 4px; font-size: 14px; }
  aside ul { list-style: none; margin: 0; padding: 0; }
  .row { display: flex; align-items: center; gap: 8px; }
  .wrap { flex-wrap: wrap; }
  .end { margin: 18px 0 8px; }
  .line { display: flex; justify-content: space-between; gap: 12px; width: calc(100% + 16px); margin: 0 -8px; padding: 4px 8px; text-align: left; }
  .line span { overflow-wrap: anywhere; min-width: 0; }
  .line small { color: var(--muted); font-size: 13px; text-align: right; }
  form { display: grid; gap: 12px; }
  form label { display: grid; gap: 4px; font-size: 14px; }
  @container (max-width: 1080px) { .split.with { grid-template-columns: minmax(0, 1fr) 320px; } }
  @container (max-width: 820px) { .split.with { grid-template-columns: minmax(0, 1fr); } aside { order: -1; position: static; max-height: none; } }
  @container (max-width: 620px) { .list .face { grid-template-columns: minmax(0, 1fr); gap: 2px; } .map, .list { padding: 12px; } }
</style>
