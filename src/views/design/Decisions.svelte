<script lang="ts">
  // What waits for the person, and everything that was decided so far.
  import { tick, untrack } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import { awaiting, decisions, filter, history, SCOPES, VERDICTS, type Awaiting, type Decision, type Filter } from "../../lib/design/decisions";
  import { usage } from "../../lib/design/gallery";
  import type { Studio } from "../../lib/design/studio.svelte";
  import DecisionCard from "./DecisionCard.svelte";
  import DecisionForm from "./DecisionForm.svelte";

  let { studio, project }: { studio: Studio; project: Project } = $props();
  const list = $derived(decisions(studio.snapshot, studio.state.entries));
  const h = $derived(history(list));
  const waiting = $derived(awaiting(studio.snapshot, studio.state.entries));
  const used = $derived(studio.snapshot ? usage(studio.snapshot) : new Map());

  // ---- history
  // svelte-ignore state_referenced_locally
  let f = $state<Filter>(studio.recall("decisions.filter", { verdict: "", scope: "", item: "", text: "", standing: false }));
  // Opened from an item elsewhere: its decisions only.
  const item = $derived(studio.place.subject || f.item || "");
  const pictures = $derived(new Set([...used].flatMap(([id, records]) => records.some((r: { id: string }) => r.id === item) ? [id] : [])));
  const found = $derived(filter(h, { ...f, item, pictures }, id => studio.title(id)));
  const items = $derived([...new Set(list.flatMap(d => [d.subject, d.record]).filter((x): x is string => !!x))].map(id => [id, studio.title(id)] as const).sort((a, b) => a[1].localeCompare(b[1])));
  let limit = $state(30);
  function set(more: Partial<Filter>) {
    f = { ...f, item, ...more };
    limit = 30;
    studio.remember("decisions.filter", f);
    if (studio.place.subject) studio.go({ tab: "decisions" });
  }
  const filtered = $derived(!!(f.verdict || f.scope || item || f.text || f.standing));

  // ---- the queue
  let queue = $state(6);
  const TYPE = { media: "Picture", record: "Record", page: "Page", quest: "Quest" };
  const kind = (a: Awaiting) => a.type === "record" ? studio.record(a.id)?.kind ?? "" : TYPE[a.type].toLowerCase();

  // ---- a new decision
  let form = $state.raw<{ subject: string; replaces?: Decision } | null>(null);
  let picking = $state(false), search = $state(""), saved = $state("");
  let box = $state<HTMLElement>();
  const everything = $derived([
    ...(studio.snapshot?.records ?? []).map(r => ({ id: r.id, title: r.title, kind: r.kind })), ...(studio.snapshot?.pages ?? []).map(p => ({ id: p.id, title: p.title, kind: "page" })),
    ...(studio.snapshot?.quests ?? []).map(q => ({ id: q.id, title: q.title, kind: "quest steps" })), ...(studio.snapshot?.media ?? []).map(m => ({ id: m.id, title: m.title, kind: "picture" })),
  ]);
  const matches = $derived.by(() => {
    const words = search.toLocaleLowerCase().split(/\s+/).filter(Boolean);
    return words.length ? everything.filter(t => words.every(w => `${t.title} ${t.id}`.toLocaleLowerCase().includes(w))).slice(0, 8) : [];
  });
  const picture = (id: string) => studio.snapshot?.media.some(m => m.id === id);
  async function decide(subject: string, replaces?: Decision) {
    // A picture is judged where it can be seen.
    if (picture(subject)) return studio.go({ tab: "visuals", subject });
    form = { subject, replaces };
    picking = false;
    search = saved = "";
    await tick();
    box?.scrollIntoView?.({ block: "nearest" });
    box?.querySelector("input")?.focus();
  }
  async function pick() {
    if (item && studio.title(item) !== item) return decide(item);
    form = null;
    picking = true;
    await tick();
    box?.querySelector("input")?.focus();
  }
  async function show(id: string) {
    if (!found.slice(0, limit).some(d => d.id === id)) {
      set({ verdict: "", scope: "", item: "", text: "", standing: false });
      limit = Math.max(30, list.findIndex(d => d.id === id) + 1);
    }
    await tick();
    const card = document.getElementById("decision-" + id);
    card?.scrollIntoView?.({ block: "center" });
    card?.focus({ preventScroll: true });
  }
  // The scope and item of a half-written decision don't follow a later click elsewhere.
  $effect(() => { void studio.place.subject; untrack(() => { picking = false; }); });
</script>

<div class="head">
  <div><h2>Decisions</h2><p class="lead">What was decided about the design, by whom and why. These are design decisions. They don't merge, release or change anything in the game.</p></div>
  <button class="primary" onclick={pick}>{item && studio.title(item) !== item ? `Decide about ${studio.title(item)}` : "Record a decision"}</button>
</div>

<div bind:this={box}>
  {#if picking}
    <section class="new" aria-label="New decision">
      <label for="decision-about"><h3>What did you decide about?</h3></label>
      <input id="decision-about" type="text" bind:value={search} placeholder="Name of an item, page, quest or picture" autocomplete="off" />
      {#if matches.length}<ul class="matches">{#each matches as t (t.id)}<li><button onclick={() => decide(t.id)}>{t.title} <span class="muted">{t.kind}</span></button></li>{/each}</ul>
      {:else if search.trim()}<p class="muted">Nothing in the open files has this name.</p>{/if}
      <button onclick={() => (picking = false)}>Cancel</button>
    </section>
  {:else if form}
    <section class="new" aria-label="New decision">
      <h3>{form.replaces ? "Replace the decision about " : "Decide about "}<button class="link" onclick={() => studio.openId(form!.subject)}>{studio.title(form.subject)}</button></h3>
      {#key form}<DecisionForm {studio} {project} subject={form.subject} replaces={form.replaces} oncancel={() => (form = null)} onsaved={id => { form = null; saved = "Saved."; void show(id); }} />{/key}
    </section>
  {/if}
</div>
<p class="saved" role="status">{saved}</p>

<section>
  <h3>Waiting for you {#if waiting.length}<span class="muted">{waiting.length}</span>{/if}</h3>
  <ul class="queue">
    {#each waiting.slice(0, queue) as a (a.type + a.id)}
      <li>
        <div><button class="link title" onclick={() => studio.openId(a.id)}>{a.title}</button> <span class="muted">{kind(a)}</span><p class="why {a.why}">{a.text}</p></div>
        <button aria-label="{a.type === 'media' ? 'Look and decide' : 'Decide'}: {a.title}" onclick={() => decide(a.id)}>{a.type === "media" ? "Look and decide" : "Decide"}</button>
      </li>
    {:else}<li class="muted">Nothing waits for a decision.</li>{/each}
  </ul>
  {#if waiting.length > queue}<button class="more" onclick={() => (queue += 20)}>Show {Math.min(20, waiting.length - queue)} more</button>{/if}
</section>

<section>
  <h3>History</h3>
  {#if list.length}
    <div class="filters" role="search" aria-label="Decisions">
      <input type="text" placeholder="Search decisions" aria-label="Search decisions" value={f.text} oninput={e => set({ text: e.currentTarget.value })} />
      <select aria-label="Decision" value={f.verdict} onchange={e => set({ verdict: e.currentTarget.value as Filter["verdict"] })}><option value="">Any decision</option>{#each Object.entries(VERDICTS) as [k, name]}<option value={k}>{name}</option>{/each}</select>
      <select aria-label="About" value={f.scope} onchange={e => set({ scope: e.currentTarget.value as Filter["scope"] })}><option value="">Concept, design and game</option>{#each Object.entries(SCOPES) as [k, name]}<option value={k}>{name}</option>{/each}</select>
      <select aria-label="Item" value={item} onchange={e => set({ item: e.currentTarget.value })}><option value="">All items</option>{#if item && !items.some(([id]) => id === item)}<option value={item}>{studio.title(item)}</option>{/if}{#each items as [id, name] (id)}<option value={id}>{name}</option>{/each}</select>
    </div>
    <div class="row status"><span class="muted" role="status">{found.length} of {list.length} {list.length === 1 ? "decision" : "decisions"}</span>
      <label><input type="checkbox" checked={f.standing} onchange={e => set({ standing: e.currentTarget.checked })} /> Hide replaced ones</label>
      {#if filtered}<button onclick={() => set({ verdict: "", scope: "", item: "", text: "", standing: false })}>Show all</button>{/if}</div>
    <div class="cards">
      {#each found.slice(0, limit) as d (d.id)}<DecisionCard {studio} {project} decision={d} history={h} onreplace={x => decide(x.subject!, x)} onshow={show} />{/each}
    </div>
    {#if !found.length}<p>No decision matches.</p>{/if}
    {#if found.length > limit}<button class="more" onclick={() => (limit += 30)}>Show {Math.min(30, found.length - limit)} more</button>{/if}
  {:else}<p class="muted">Nothing has been decided yet, and no decisions came with the files.</p>{/if}
</section>

<style>
  .head { display: flex; gap: 20px; align-items: flex-start; justify-content: space-between; flex-wrap: wrap; }
  .head > div { flex: 1 1 340px; }
  .head .primary { min-height: 40px; border-radius: 10px; padding: 0 18px; }
  h2 { font-size: 26px; margin: 0; }
  h3 { font-size: 18px; margin: 0 0 14px; }
  h3 span { font-weight: 400; margin-left: 6px; }
  .lead { margin: 6px 0 0; font-size: 15.5px; max-width: 62ch; }
  .new { margin-top: 24px; padding: 22px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); }
  .new > input { padding: 10px 12px; border-radius: 10px; margin-bottom: 12px; }
  .matches { list-style: none; margin: 0 0 12px; padding: 0; display: grid; gap: 4px; }
  .matches button { width: 100%; text-align: left; min-height: 38px; border-color: transparent; }
  .saved { margin: 10px 0 0; min-height: 21px; color: var(--ok); }
  section + section { margin-top: 44px; }
  .queue { list-style: none; margin: 0; padding: 0; }
  .queue li { display: flex; gap: 16px; align-items: center; justify-content: space-between; padding: 13px 0; border-top: 1px solid var(--border); }
  .queue li:last-child { border-bottom: 1px solid var(--border); }
  .queue p { margin: 2px 0 0; font-size: 14px; }
  .queue li > button { flex: none; min-height: 36px; border-radius: 10px; }
  .title { font-size: 15.5px; font-weight: 600; }
  .why { color: var(--muted); } .why.changed, .why.review { color: var(--warn); }
  .link { border: none; background: none; padding: 0; text-align: left; font-weight: 600; }
  .link:hover { background: none; text-decoration: underline; text-underline-offset: 3px; }
  .filters { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 160px), 1fr)); gap: 10px; }
  .filters :is(input, select) { min-height: 40px; border-radius: 10px; min-width: 0; }
  .status { margin: 14px 0; gap: 18px; flex-wrap: wrap; }
  .status label { display: flex; gap: 7px; align-items: center; }
  .cards { display: grid; gap: 14px; }
  .more { margin-top: 16px; min-height: 40px; border-radius: 10px; }
  @container (max-width: 640px) { .new { padding: 16px; } .queue li { flex-wrap: wrap; } }
</style>
