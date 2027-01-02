<script lang="ts">
  // The plan: the project's GitHub board as four lanes. Council moves the cards on what it saw happen, and people can always move them too.
  import { onMount, tick, untrack } from "svelte";
  import { api, onEvent, previewUrl, type Project } from "../../lib/api.svelte";
  import { CATEGORIES, ago, inCard, lanesOf, rowsOf, stageOf, tagCounts, tagsOf, wholeOf, type Category, type Lane, type Plan, type PlanCard } from "../../lib/design/plan";
  import { docDrafts } from "../../lib/design/drafts.svelte";
  import { trail, type PlanSpot } from "../../lib/back.svelte";
  import { planLink } from "../../lib/design/openPlan.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import { features } from "../../lib/features.svelte";
  import PlanDetails from "./PlanDetails.svelte";
  import PlanDocs from "./PlanDocs.svelte";
  import PlanModel from "./PlanModel.svelte";
  import PlanPhases from "./PlanPhases.svelte";
  import PlanRecent from "./PlanRecent.svelte";
  import PlanSetup from "./PlanSetup.svelte";

  let { studio, project }: { studio: Studio; project: Project } = $props();
  type View = "board" | "model" | "phases" | "docs" | "recent" | "activity";
  // svelte-ignore state_referenced_locally
  const saved = studio.recall<{ view: View; q: string; category: Category | null; tag: string | null; rows?: boolean }>("plan", { view: "board", q: "", category: null, tag: null });
  let view = $state(saved.view), q = $state(saved.q), category = $state(saved.category), tag = $state(saved.tag), rows = $state(saved.rows ?? false);
  $effect(() => studio.remember("plan", { view, q, category, tag, rows }));

  // The feature list beside this page has read the plan already. It is shown until this page has read it too.
  // svelte-ignore state_referenced_locally
  let plan = $state.raw<Plan | null>(features.projectId === project.id ? features.plan : null);
  /** Read by this page. What is new since then, such as a card somebody follows a link to, is in it. */
  let read = $state(false);
  let failed = $state(""), busy = $state(false), loading = $state(true), setup = $state(false);
  let open = $state<string | null>(null), doc = $state<string | null>(null);
  let run = 0;
  async function load(refresh = false) {
    const mine = ++run;
    loading = true;
    try { const p = await api.designPlan(project.id, refresh); if (mine === run) { plan = p; read = true; void pictures(); if (refresh) failed = ""; } }
    catch (e) { if (mine === run) failed = String(e); }
    finally { if (mine === run) loading = false; }
  }
  // The newest picture that a worker shared goes on its card.
  let picture = $state.raw<ReadonlyMap<string, { id: string; at: number }>>(new Map());
  async function pictures() {
    try {
      const all = new Map<string, { id: string; at: number }>();
      for (const v of await api.visualsList(project.id)) if (v.thread_id && v.mime.startsWith("image/") && (all.get(v.thread_id)?.at ?? 0) < v.created_at) all.set(v.thread_id, { id: v.id, at: v.created_at });
      picture = all;
    } catch { /* The cards do without. */ }
  }
  const partOf = (c: PlanCard) => plan?.parts.find(p => p.id === c.part)?.title;
  const pictureOf = (c: PlanCard) => c.workers.flatMap(w => picture.get(w.id) ?? []).sort((a, b) => b.at - a.at)[0];
  /** One change at a time. An answer that was asked for earlier never replaces a newer one. */
  async function change(what: () => Promise<Plan>): Promise<boolean> {
    if (busy) return false;
    busy = true;
    failed = "";
    const mine = ++run;
    try { const p = await what(); if (mine === run) { plan = p; read = true; } return true; }
    catch (e) { failed = String(e); return false; }
    finally { busy = false; loading = false; if (mine !== run) void load(); }
  }
  onMount(() => {
    let off: (() => void) | undefined, gone = false;
    void onEvent<{ project_id: string }>("plan-changed", p => { if (p.project_id === project.id) void load(); }).then(stop => { if (gone) stop(); else off = stop; });
    // What Council remembers first, then what GitHub says now.
    void load().then(() => { if (!gone && plan?.board) void load(true); });
    const t = setInterval(() => { now = Date.now(); }, 30_000), g = setInterval(() => { if (plan?.board && !document.hidden) void load(true); }, 120_000);
    return () => { gone = true; off?.(); clearInterval(t); clearInterval(g); };
  });
  let now = $state(Date.now());
  $effect(() => { void plan; now = Date.now(); });

  const cards = $derived(plan?.cards ?? []);
  const filter = $derived({ q, category, tag });
  const lanes = $derived(lanesOf(cards, filter));
  const byPart = $derived(plan && rows ? rowsOf(plan, filter) : []);
  const tags = $derived(tagCounts(cards));
  const opened = $derived(cards.find(c => c.id === open) ?? null);
  const behind = $derived(plan?.docs.filter(d => d.behind !== null).length ?? 0);
  const filtered = $derived(!!q.trim() || !!category || !!tag);
  $effect(() => { if (tag && read && !tags.some(([t]) => t === tag)) untrack(() => (tag = null)); });
  const PAGE = 25;
  let more = $state<Record<string, number>>({});

  // ---- asking for something
  let asked = $state(""), details = $state(""), kind = $state<Category | null>(null), tagText = $state(""), start = $state(true), wide = $state(false);
  let said = $state("");
  async function ask(e: SubmitEvent) {
    e.preventDefault();
    const title = asked.trim();
    if (!title) return;
    let number: number | null = null;
    const ok = await change(async () => { const made = await api.designPlanAdd(project.id, { title, body: details.trim(), category: kind, tags: tagsOf(tagText) }); number = made.number; return made.plan; });
    if (!ok) return;
    // The card is saved from here on, whatever happens to the rest.
    said = number ? `“${title}” is planned.` : `“${title}” is saved. Council adds it to GitHub as soon as that works, and you can start it then.`;
    if (start && number && await begin(number)) said = `“${title}” is planned, and the coordinator was asked to start on it.`;
    asked = details = tagText = "";
    kind = null;
    wide = false;
    setTimeout(() => (said = ""), 8000);
  }

  async function begin(number: number): Promise<boolean> {
    try { await api.designPlanStart(project.id, number); return true; }
    catch (e) { failed = `The card is planned, but the coordinator couldn't be asked to start: ${e}`; return false; }
  }
  /** The newest worker that still has something to do. */
  const busyOf = (c: PlanCard) => c.workers.filter(w => w.stage !== "done").at(-1);

  // ---- moving by hand
  let dragged = $state<string | null>(null), over = $state<string | null>(null);
  const move = (c: PlanCard, lane: Lane) => c.lane === lane ? Promise.resolve(true) : change(() => api.designPlanMove(project.id, c.id, lane));
  /** In a row of another part, the card goes to that part too. */
  async function drop(e: DragEvent, lane: Lane | null, part?: string | null) {
    e.preventDefault();
    const c = cards.find(x => x.id === dragged);
    dragged = over = null;
    if (!c || !lane || !await move(c, lane)) return;
    if (part !== undefined && c.number && (c.part ?? null) !== part) await change(() => api.designPlanFile(project.id, { number: c.number! }, part));
  }
  let from: HTMLElement | null = null, root = $state<HTMLElement>();
  function show(c: PlanCard, el: HTMLElement | null) { from = el; open = c.id; }
  function close() {
    const id = open;
    open = null;
    // A card that was filed meanwhile is drawn again somewhere else. A part that it covered comes back. It can also be
    // gone, or in a part that is closed.
    void tick().then(() => (from?.isConnected ? from : root?.querySelector<HTMLElement>(`[data-card="${CSS.escape(id ?? "")}"], aside`) ?? root?.querySelector<HTMLElement>(".bar .views [aria-pressed=true]"))?.focus());
  }
  function clear() { q = ""; category = tag = null; }
  /** On the board, whatever is filtered away or further down its lane. */
  function reveal(c: PlanCard) {
    clear();
    view = "board";
    const lane = lanesOf(cards, { q: "", category: null, tag: null }).find(l => l.cards.some(x => x.id === c.id));
    if (lane) more[lane.name] = Math.max(more[lane.name] ?? 0, Math.floor(lane.cards.findIndex(x => x.id === c.id) / PAGE));
    from = null;
  }
  async function showOnBoard(c: PlanCard) {
    reveal(c);
    await tick();
    const el = root?.querySelector<HTMLElement>(".card.selected");
    el?.focus({ preventScroll: true });
    el?.scrollIntoView?.({ block: "center" });
  }
  function readDoc(id: string) { open = null; doc = id; view = "docs"; }
  function openCard(number: number) { const c = cards.find(x => x.number === number); if (c) { reveal(c); open = c.id; } }

  // ---- a link from elsewhere in Council
  let part = $state.raw<{ id: string } | null>(null);
  // The part that is open in the design tree. It closes with the tree.
  let partOpen = $state<string | null>(null), model = $state<PlanModel>();
  $effect(() => { if (view !== "model") partOpen = null; });
  $effect(() => {
    const to = planLink.to;
    if (!read || to?.projectId !== project.id) return;
    untrack(() => {
      planLink.to = null;
      doc = to.doc ?? null;
      part = to.part ? { id: to.part } : null;
      partOpen = to.part ?? null;
      view = part ? "model" : doc ? "docs" : "board";
      from = null;
      open = to.card ?? null;
      // A filter that was left on would hide the card, or empty the board.
      const c = cards.find(x => x.id === to.card);
      if (c) reveal(c); else if (view === "board") clear();
    });
  });
  /** Whether it is still in the plan. */
  const has = (kind: "card" | "part" | "doc", id: string | null) => !!plan && (kind === "card" ? plan.cards : kind === "part" ? plan.parts : plan.docs).some(x => x.id === id);
  $effect(() => { if (read && plan) untrack(() => trail.keep(project.id, has)); });
  // Whoever opens something in the older copy, before Back got there, stays with that.
  let before: string | undefined;
  $effect(() => {
    const now = JSON.stringify([view, open, partOpen, doc]);
    if (!read && before !== undefined && before !== now) untrack(() => { if (trail.toPlan?.projectId === project.id) trail.toPlan = null; });
    before = now;
  });
  // Council's Back button. The filters stay as they are. It goes there before the spot is reported, as in DesignStudio.
  $effect(() => {
    const to = trail.toPlan;
    if (!read || to?.projectId !== project.id) return;
    untrack(() => {
      trail.toPlan = null;
      const { spot } = to;
      from = null;
      doc = spot.doc;
      open = spot.card;
      view = spot.view as View;
      if (spot.part !== partOpen) {
        part = spot.part ? { id: spot.part } : null;
        if (!part) model?.leave();
        partOpen = spot.part;
      }
    });
  });
  $effect(() => {
    if (!read) return;
    // A doc that is being started has no page to come back to yet. Its text is kept with the unsaved ones.
    const mine: { projectId: string; spot: PlanSpot } = { projectId: project.id, spot: { view, card: view !== "docs" && has("card", open) ? open : null, part: view === "model" && has("part", partOpen) ? partOpen : null, doc: view === "docs" && has("doc", doc) ? doc : null } };
    const s = mine.spot, d = s.doc && plan?.docs.find(x => x.id === s.doc);
    if (opened && s.card) s.name = `card ${opened.number ? `#${opened.number} ` : ""}“${opened.title}”`;
    else if (s.part) s.name = `part “${plan?.parts.find(p => p.id === s.part)?.title}”`;
    else if (d) s.name = `doc “${d.title}”`;
    trail.plan = mine;
    return () => { if (trail.plan === mine) trail.plan = null; };
  });
  const unsaved = $derived(docDrafts.unsaved(project.id).length);
</script>

<div class="plan" bind:this={root}>
  {#if plan?.problem || (plan && !plan.board)}
    <PlanSetup {plan} {project} {busy} {change} onagain={() => load(true)} />
  {/if}
  {#if failed}<p class="error" role="alert">{failed} <button class="ghost" onclick={() => { failed = ""; void load(true); }}>Try again</button></p>{/if}

  {#if plan?.board}
    <form class="ask" onsubmit={ask}>
      <label class="hidden" for="plan-ask">What should the game have?</label>
      <div class="line">
        <input id="plan-ask" type="text" maxlength="200" bind:value={asked} placeholder="Ask for a feature, a fix or a design, in a few words" autocomplete="off" />
        <button type="button" class="ghost" aria-expanded={wide} onclick={() => (wide = !wide)}>{wide ? "Less" : "Add details"}</button>
        <button class="primary" disabled={busy || !asked.trim()}>{start ? "Plan and start" : "Only plan it"}</button>
      </div>
      {#if wide}
        <div class="wide">
          <label>What you have in mind<textarea rows="3" bind:value={details} placeholder="Optional. The coordinator fills in the rest."></textarea></label>
          <label>Kind<select bind:value={kind}><option value={null}>Council picks</option>{#each CATEGORIES as c}<option>{c}</option>{/each}</select></label>
          <label>Tags<input type="text" bind:value={tagText} placeholder="Council adds them, or type your own: fishing, economy" /></label>
          <label class="check"><input type="checkbox" bind:checked={start} /> Ask the coordinator to start on it now</label>
        </div>
      {/if}
      <p class="said" class:some={said} role="status">{said}</p>
    </form>
  {/if}

  {#if plan}
    <div class="bar">
      <div class="views" role="group" aria-label="Show">
        <button aria-pressed={view === "board"} onclick={() => (view = "board")}>Board</button>
        <button aria-pressed={view === "model"} onclick={() => (view = "model")}>Design tree</button>
        <button aria-pressed={view === "phases"} onclick={() => (view = "phases")}>Phases</button>
        <button aria-pressed={view === "docs"} onclick={() => { doc = null; view = "docs"; }}>Design docs{#if behind}<span class="mark">{behind} to check</span>{/if}{#if unsaved}<span class="mark">{unsaved} not saved</span>{/if}</button>
        <button aria-pressed={view === "recent"} onclick={() => (view = "recent")}>Recent work</button>
        <button aria-pressed={view === "activity"} onclick={() => (view = "activity")}>Activity</button>
      </div>
      {#if view === "board"}
        <input class="find" type="text" bind:value={q} placeholder="Find a card" aria-label="Find a card" />
        <select bind:value={category} aria-label="Kind"><option value={null}>Every kind</option>{#each CATEGORIES as c}<option>{c}</option>{/each}</select>
        {#if tags.length}<select bind:value={tag} aria-label="Tag"><option value={null}>Every tag</option>{#each tags as [t, n]}<option value={t}>{t} ({n})</option>{/each}</select>{/if}
        {#if plan.parts.length}<label class="rows"><input type="checkbox" bind:checked={rows} /> A row for each part</label>{/if}
        {#if filtered}<button class="ghost" onclick={clear}>Clear</button>{/if}
      {/if}
      <span class="grow"></span>
      {#if plan.board}
        <button class="auto" class:on={plan.auto} aria-expanded={setup} onclick={() => (setup = !setup)}><span class="light"></span>{plan.auto ? "Council keeps this up to date" : "Moved by hand only"}</button>
        <button class="ghost" disabled={loading} onclick={() => load(true)} aria-label="Refresh" title={`Read from GitHub ${ago(plan.fetched_at, now)}. Read it again`}><span class:turn={loading}>↻</span></button>
      {/if}
    </div>
    {#if setup && plan.board}<PlanSetup {plan} {project} {busy} {change} settings onclose={() => (setup = false)} />{/if}

    <!-- A card opens beside what it was clicked in. The docs may hold unsaved text, so they have no room for one. -->
    {@const beside = view === "docs" || (view === "board" && !plan.board) ? null : opened}
    <div class="split" class:with={beside} class:lanes={view === "board"}>
      <div class="main">
        {#if view === "board" && plan.board}
          {#if rows && plan.parts.length}
            <div class="grid" class:five={lanes.length > 4}>
              <span class="corner"></span>{#each lanes as l (l.id)}<h3 title={l.help}>{l.name}<span>{l.cards.length}</span></h3>{/each}
              {#each byPart as r (r.node?.part.id ?? "none")}
                <button class="side" disabled={!r.node} onclick={() => (view = "model")}>{#if r.node}<small>{r.node.part.kind}</small><strong>{r.node.part.title}</strong><small>{r.node.cards.filter(c => c.lane === "done").length} of {r.node.cards.length} completed</small>{:else}<strong>Not in a part yet</strong>{/if}</button>
                {#each r.lanes as l (l.id)}
                  {@const key = (r.node?.part.id ?? "none") + " " + l.id}
                  <!-- svelte-ignore a11y_no_static_element_interactions -->
                  <div class="cell" class:over={over === key} aria-label="{r.node?.part.title ?? 'No part'}, {l.name}" role="group"
                    ondragover={e => { if (dragged && l.id) { e.preventDefault(); over = key; } }} ondragleave={e => { if (over === key && !e.currentTarget.contains(e.relatedTarget as Node | null)) over = null; }} ondrop={e => drop(e, l.id, r.node?.part.id ?? null)}><span class="in">{l.name}</span>{#each l.cards as c (c.id)}{@render item(c)}{/each}</div>
                {/each}
              {:else}<p class="none wide-none">Nothing matches</p>{/each}
            </div>
          {:else}<div class="board" class:five={lanes.length > 4}>
            {#each lanes as l (l.id)}
              <section class="lane" class:over={over !== null && over === l.id} aria-labelledby="lane-{l.id}" role="group"
                ondragover={e => { if (dragged && l.id) { e.preventDefault(); over = l.id; } }} ondragleave={e => { if (over === l.id && !e.currentTarget.contains(e.relatedTarget as Node)) over = null; }} ondrop={e => drop(e, l.id)}>
                <h3 id="lane-{l.id}" title={l.help}>{l.name}<span>{l.cards.length}</span></h3>
                <div class="cards">
                  {#each l.cards.slice(0, PAGE * (1 + (more[l.name] ?? 0))) as c (c.id)}{@render item(c)}{:else}<p class="none">{filtered ? "Nothing matches" : l.help}</p>{/each}
                </div>
                {#if l.cards.length > PAGE * (1 + (more[l.name] ?? 0))}<button class="ghost" onclick={() => (more[l.name] = (more[l.name] ?? 0) + 1)}>Show more of {l.cards.length}</button>{/if}
              </section>
            {/each}
          </div>{/if}
        {:else if view === "model"}
          <PlanModel bind:this={model} bind:open={partOpen} start={part} {plan} {studio} {project} {busy} {change} card={open} oncard={show} onpart={() => { open = null; part = null; }} ondoc={readDoc} onrows={() => { rows = true; view = "board"; }} />
        {:else if view === "phases"}
          <PlanPhases {plan} card={open} oncard={show} onpart={id => { open = null; part = { id }; partOpen = id; view = "model"; }} ontree={() => (view = "model")} />
        {:else if view === "recent"}
          <PlanRecent {plan} {studio} {project} card={open} oncard={show} />
        {:else if view === "docs"}
          <PlanDocs {plan} {project} {busy} {now} {change} bind:open={doc} oncard={openCard} />
        {:else if view === "activity"}
          {#if plan.log.length}
            <ol class="log">
              {#each plan.log as m (m.id)}
                <li><span class="when">{ago(m.at, now)}</span>
                  <div><strong>{#if m.number && cards.some(c => c.number === m.number)}<button class="link" onclick={e => show(cards.find(c => c.number === m.number)!, e.currentTarget)}>{m.title}</button>{:else}{m.title}{/if}</strong>
                    <span>{m.text}</span>{#if m.why}<span class="muted">{m.why}</span>{/if}</div>
                  <span class="muted by">{m.by}</span></li>
              {/each}
            </ol>
          {:else}<p class="none wide-none">Nothing has moved yet. Every change that Council makes will be listed here with its reason.</p>{/if}
        {/if}
      </div>
      {#if beside}
        {#key beside.id}<PlanDetails card={beside} {plan} {project} {busy} {now} {change} {move} {begin} onclose={close} oncard={c => { open = c.id; }} ondoc={readDoc} onnewdoc={() => { doc = "new:" + beside.number; view = "docs"; }} onboard={view !== "board" && plan.board ? () => showOnBoard(beside) : undefined} />{/key}
      {/if}
    </div>
  {:else if !plan && loading}<p class="muted">Opening the plan…</p>{/if}
</div>

{#snippet item(c: PlanCard)}
  {@const docs = plan!.docs.filter(d => c.number !== null && d.cards.includes(c.number))}
  {@const inner = inCard(cards, c)}
  {@const done = inner.filter(x => x.lane === "done").length}
  {@const whole = wholeOf(cards, c)}
  <button class="card" class:selected={open === c.id} class:dragged={dragged === c.id} data-card={c.id} data-kind={c.category} draggable={c.kind !== "waiting"}
    ondragstart={e => { dragged = c.id; e.dataTransfer?.setData("text/plain", c.title); }} ondragend={() => (dragged = over = null)} onclick={e => show(c, e.currentTarget)}>
    <span class="top"><span class="kind">{c.category ?? (c.kind === "pull_request" ? "Pull request" : "No kind yet")}</span><span class="muted">{c.number ? "#" + c.number : ""}</span></span>
    <strong>{c.title}</strong>
    {#if whole}<span class="reason">In #{whole.number} {whole.title}</span>{/if}
    {#if inner.length}<span class="inner"><span class="track"><i style:width="{100 * done / inner.length}%"></i></span>{done} of {inner.length} {inner.length === 1 ? "card" : "cards"} completed</span>{/if}
    {#if partOf(c) && !rows}<span class="reason">{partOf(c)}</span>{/if}
    {#if pictureOf(c)}<img src={previewUrl(pictureOf(c)!.id)} alt="" loading="lazy" />{/if}
    {#if c.tags.length}<span class="tags">{#each c.tags.slice(0, 4) as t}<span>{t}</span>{/each}{#if c.tags.length > 4}<span>+{c.tags.length - 4}</span>{/if}</span>{/if}
    {#if c.waiting}<span class="reason bad">{c.waiting}</span>
    {:else if c.reason && busyOf(c)}<span class="worker {stageOf(busyOf(c)!.stage)[1]}"><i></i>{c.reason}</span>
    {:else if c.reason && !inner.length}<span class="reason">{c.reason}</span>
    {:else if busyOf(c)}<span class="worker {stageOf(busyOf(c)!.stage)[1]}"><i></i>T{busyOf(c)!.number} · {stageOf(busyOf(c)!.stage)[0]}</span>{/if}
    {#if docs.length}<span class="reason" class:warn={docs.some(d => d.behind !== null)}>{docs.length === 1 ? "1 design doc" : docs.length + " design docs"}{docs.some(d => d.behind !== null) ? ", to be checked" : ""}</span>{/if}
  </button>
{/snippet}

<style>
  .plan { container-type: inline-size; max-width: 1560px; margin: 0 auto; font-size: 15px; line-height: 1.5; }
  button, select, input[type="text"] { min-height: 38px; border-radius: 10px; }
  .hidden { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  .error { margin: 0 0 14px; padding: 10px 16px; border-radius: 10px; background: var(--code-bg); color: var(--bad); }
  .ask { margin-bottom: 14px; }
  .line { display: flex; gap: 8px; flex-wrap: wrap; }
  .line input { flex: 1 1 260px; min-height: 46px; padding: 0 16px; font-size: 16px; border-radius: 12px; }
  .line button { min-height: 46px; border-radius: 12px; }
  .wide { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 12px 16px; margin-top: 12px; padding: 16px 18px; background: var(--surface); border: 1px solid var(--border); border-radius: 14px; }
  .wide label { display: grid; gap: 4px; font-size: 14px; }
  .wide label:first-child, .check { grid-column: 1 / -1; }
  .wide .check { display: flex; align-items: center; gap: 8px; }
  .said { margin: 0; font-size: 14px; color: var(--ok); }
  .said.some { margin: 6px 4px 0; }
  .bar { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin-bottom: 16px; }
  .bar select { width: auto; max-width: 180px; }
  .find { flex: 0 1 190px; }
  .grow { flex: 1; }
  .views { display: flex; border: 1px solid var(--border); border-radius: 12px; overflow: hidden; background: var(--surface); }
  .views button { border: none; border-radius: 0; background: none; padding: 0 16px; white-space: nowrap; }
  .views button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .views button:focus-visible { outline-offset: -3px; }
  .mark { margin-left: 8px; font-size: 12.5px; opacity: 0.85; }
  .auto { display: flex; align-items: center; gap: 8px; background: none; }
  .turn { display: inline-block; opacity: 0.4; }
  .light { width: 9px; height: 9px; border-radius: 50%; border: 1.5px solid var(--muted); }
  .on .light { background: var(--ok); border-color: var(--ok); }

  .split.with { display: grid; grid-template-columns: minmax(0, 1fr) 380px; gap: 16px; align-items: start; }
  .main { min-width: 0; }
  .board { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 12px; align-items: stretch; }
  .board.five { grid-template-columns: repeat(5, minmax(0, 1fr)); }
  .lane { min-width: 0; min-height: 240px; padding: 14px 10px 18px; border-radius: 16px; background: var(--sidebar); border: 1px solid transparent; }
  .lane.over { border-color: var(--accent); background: var(--selected); }
  h3 { display: flex; justify-content: space-between; margin: 0 6px 12px; font-size: 16px; font-weight: 650; }
  h3 span { color: var(--muted); font-weight: 400; }
  .cards { display: grid; gap: 10px; }
  .none { margin: 0 6px; font-size: 14px; color: var(--muted); }
  .card { position: relative; display: grid; gap: 6px; width: 100%; text-align: left; padding: 12px 14px 12px 18px; border-radius: 12px; background: var(--surface); line-height: 1.4; overflow: hidden; --hue: var(--muted); }
  .card::before { content: ""; position: absolute; inset: 0 auto 0 0; width: 5px; background: var(--hue); }
  .card[data-kind="Design"] { --hue: var(--kind-design); }
  .card[data-kind="Programming"] { --hue: var(--syn-title); }
  .card[data-kind="Art"] { --hue: var(--claude); }
  .card[data-kind="Audio"] { --hue: var(--kind-signoff); }
  .card[data-kind="Writing"] { --hue: var(--warn); }
  .card[data-kind="Bug"] { --hue: var(--bad); }
  .card:hover:not(:disabled) { background: color-mix(in srgb, var(--selected) 45%, var(--surface)); }
  .card.selected { border-color: var(--accent); }
  .card.dragged { opacity: 0.45; }
  .card strong { font-weight: 600; overflow-wrap: anywhere; }
  .top { display: flex; justify-content: space-between; font-size: 13px; }
  .kind { color: var(--hue); font-weight: 600; }
  .card img { width: 100%; height: 110px; object-fit: cover; border-radius: 8px; }
  .rows { display: flex; align-items: center; gap: 7px; white-space: nowrap; padding: 0 4px; }
  .grid { display: grid; grid-template-columns: 170px repeat(4, minmax(0, 1fr)); gap: 10px; align-items: stretch; }
  .grid.five { grid-template-columns: 150px repeat(5, minmax(0, 1fr)); }
  .grid h3 { margin: 0; padding: 10px 14px; border-radius: 12px; background: var(--sidebar); }
  .grid .wide-none { grid-column: 1 / -1; }
  .side { display: grid; gap: 2px; align-content: start; text-align: left; padding: 12px 14px; border: none; border-radius: 12px; background: var(--sidebar); opacity: 1; }
  .side strong { font-weight: 600; overflow-wrap: anywhere; }
  .side small { color: var(--muted); font-size: 13px; }
  .cell { display: grid; gap: 8px; align-content: start; min-width: 0; min-height: 54px; padding: 6px; border-radius: 12px; border: 1px dashed var(--border); }
  .cell.over { border-color: var(--accent); background: var(--selected); }
  .in { display: none; }
  .tags { display: flex; flex-wrap: wrap; gap: 4px; }
  .tags span { padding: 0 8px; border-radius: 999px; background: var(--code-bg); font-size: 12.5px; }
  .worker { display: flex; align-items: baseline; gap: 7px; font-size: 13.5px; color: var(--muted); }
  .worker i { flex: none; width: 8px; height: 8px; border-radius: 50%; background: var(--muted); }
  .worker.busy i { background: var(--accent); animation: pulse 1.8s ease-in-out infinite; }
  .worker.ok i { background: var(--ok); }
  .worker.warn i { background: var(--warn); }
  .worker.bad i { background: var(--bad); }
  @keyframes pulse { 50% { opacity: 0.35; } }
  @media (prefers-reduced-motion: reduce) { .worker.busy i { animation: none; } }
  .reason { font-size: 13.5px; color: var(--muted); overflow-wrap: anywhere; }
  .inner { display: grid; gap: 4px; font-size: 13.5px; color: var(--muted); }
  .track { height: 5px; border-radius: 999px; background: var(--code-bg); overflow: hidden; }
  .track i { display: block; height: 100%; background: var(--ok); }
  .reason.warn { color: var(--warn); }
  .reason.bad { color: var(--bad); }

  .log { list-style: none; margin: 0; padding: 0; max-width: 900px; border: 1px solid var(--border); border-radius: 14px; background: var(--surface); }
  .log li { display: grid; grid-template-columns: 96px minmax(0, 1fr) auto; gap: 14px; padding: 12px 18px; }
  .log li + li { border-top: 1px solid var(--border); }
  .log div { display: grid; }
  .when, .by { color: var(--muted); font-size: 13.5px; }
  .link { min-height: 0; padding: 0; border: none; background: none; font-weight: inherit; text-align: left; text-decoration: underline; text-underline-offset: 3px; text-decoration-color: var(--border); }
  .wide-none { max-width: 60ch; }

  /* Four lanes need the width. A tree or a list keeps a narrower card beside it for longer. */
  @container (max-width: 1080px) {
    .split.with { grid-template-columns: minmax(0, 1fr) 320px; }
    .split.with.lanes { grid-template-columns: minmax(0, 1fr); }
    .split.with.lanes > :global(.details) { order: -1; position: static; max-height: none; }
  }
  @container (max-width: 820px) {
    .split.with { grid-template-columns: minmax(0, 1fr); }
    .split.with > :global(.details) { order: -1; position: static; max-height: none; }
  }
  @container (max-width: 820px) {
    .board, .board.five { grid-template-columns: minmax(0, 1fr); }
    .lane { min-height: 0; }
    .grid, .grid.five { grid-template-columns: minmax(0, 1fr); }
    .grid h3, .corner, .cell:not(:has(.card)) { display: none; }
    .in { display: block; font-size: 13px; color: var(--muted); }
    .wide { grid-template-columns: minmax(0, 1fr); }
    .views { flex-wrap: wrap; }
    .views button { flex: 1 1 auto; }
    .log li { grid-template-columns: minmax(0, 1fr); gap: 2px; }
  }
</style>
