<script lang="ts">
  // The design docs that Council, its workers and people write for the cards. Every save is a new version.
  import { untrack } from "svelte";
  import Markdown from "../../lib/Markdown.svelte";
  import { api, type Project } from "../../lib/api.svelte";
  import { docDrafts } from "../../lib/design/drafts.svelte";
  import { ago, flat, treeOf, type Plan, type PlanDoc } from "../../lib/design/plan";

  let { plan, project, busy, now, change, open = $bindable(), oncard }: {
    plan: Plan; project: Project; busy: boolean; now: number; change: (what: () => Promise<Plan>) => Promise<boolean>;
    /** A doc's ID, `new` or `new:<card number>`. */
    open: string | null; oncard: (number: number) => void;
  } = $props();
  const fresh = $derived(open?.startsWith("new") ?? false);
  const doc = $derived(plan.docs.find(d => d.id === open) ?? null);
  let q = $state("");
  const nodes = $derived(flat(treeOf(plan)));
  const partOf = (d: PlanDoc) => nodes.find(n => n.part.id === d.part);
  const trail = (d: PlanDoc) => { const n = partOf(d); return n ? [...n.path, n.part.id].map(id => plan.parts.find(p => p.id === id)!.title).join(" › ") : ""; };
  const list = $derived([...plan.docs].filter(d => q.toLowerCase().split(/\s+/).every(w => `${d.title} ${trail(d)} ${d.cards.map(n => card(n)?.title).join(" ")}`.toLowerCase().includes(w)))
    .sort((a, b) => Number(b.behind !== null) - Number(a.behind !== null) || b.updated_at - a.updated_at));
  // Filed like the design tree: each part that has docs, in its order.
  const groups = $derived([...nodes.map(n => ({ id: n.part.id, name: "", docs: list.filter(d => d.part === n.part.id) })), { id: "", name: plan.parts.length ? "Not in a part yet" : "", docs: list.filter(d => !partOf(d)) }].filter(g => g.docs.length));
  const card = (n: number) => plan.cards.find(c => c.number === n);

  let version = $state(0), text = $state<string | null>(null), problem = $state("");
  const latest = $derived(doc?.version ?? 0);
  // The newest version, also when one arrives while the doc is open.
  $effect(() => { void open; const n = latest; untrack(() => (version = n)); });
  $effect(() => {
    const id = doc?.id, n = version;
    if (!id || !n) return;
    let gone = false;
    problem = "";
    api.designPlanDoc(project.id, id, n).then(t => { if (!gone) text = t; }, e => { if (!gone) { text = null; problem = String(e); } });
    return () => { gone = true; };
  });

  const keyOf = (id: string | null, of = project.id) => of + "/" + (id ?? "");
  /** Its fields are bound with `?.`: they are read once more while the form goes away. */
  const draft = $derived(open === null ? null : docDrafts.get(keyOf(open)));
  $effect(() => {
    const key = keyOf(open), isNew = fresh;
    untrack(() => { text = null; if (isNew && !docDrafts.get(key)) docDrafts.start(key, { title: card(Number(open?.split(":")[1]))?.title ?? "", text: "", base: 0 }); });
    return () => docDrafts.leave(key);
  });
  function edit() { docDrafts.start(keyOf(open), { title: doc!.title, text: text ?? "", base: latest }); }
  const unsaved = $derived(docDrafts.unsaved(project.id));
  async function save(e: SubmitEvent) {
    e.preventDefault();
    const was = open, held = draft!, d = { ...held }, id = fresh ? null : open, number = fresh ? Number(open?.split(":")[1]) || null : null, known = new Set(plan.docs.map(d => d.id));
    const of = project.id;
    let after: Plan | undefined;
    if (!await change(async () => (after = await api.designPlanDocSave(of, { id, title: d.title.trim(), text: d.text, number })))) return;
    // After the wait this page may show another project, or be gone. So neither `project` nor `plan` is read from here on.
    const made = after?.docs.find(d => id ? d.id === id : !known.has(d.id));
    const own = docDrafts.saved(keyOf(was, of), held, d, keyOf(made?.id ?? was, of), made && { base: made.version });
    // Something else may have been opened while it was saved.
    if (own && !id && open === was) open = made?.id ?? null;
  }
</script>

{#if draft}
  <form class="edit" onsubmit={save}>
    <label>Title<input type="text" bind:value={() => draft?.title ?? "", v => { if (draft) draft.title = v; }} maxlength="200" /></label>
    <label>Text, in Markdown<textarea rows="22" bind:value={() => draft?.text ?? "", v => { if (draft) draft.text = v; }}></textarea></label>
    {#if !fresh && latest > draft.base}<p class="warn">Version {latest} was written meanwhile. Saving adds yours on top of it, so look at that one first.</p>{/if}
    <div class="row"><button class="primary" disabled={busy || !draft.title.trim() || !draft.text.trim()}>Save as a new version</button><button type="button" onclick={() => { docDrafts.drop(keyOf(open)); if (fresh) open = null; }}>Cancel</button></div>
  </form>
{:else if doc}
  <article>
    <div class="row wrap"><button class="ghost" onclick={() => (open = null)}>← All docs</button><span class="grow"></span>
      {#if doc.version > 1}<select bind:value={version} aria-label="Version">{#each Array.from({ length: doc.version }, (_, i) => doc!.version - i) as n}<option value={n}>Version {n}{n === doc.version ? ", newest" : ""}</option>{/each}</select>{/if}
      <button disabled={text === null || version !== doc.version} onclick={edit}>Edit</button></div>
    <p class="muted">Last changed by {doc.author}, {ago(doc.updated_at, now)}</p>
    {#if doc.behind !== null}<p class="warn note">#{doc.behind} was completed after this was written. {plan.auto ? "Council asked the coordinator to check it." : "Check whether it still describes the game."}</p>{/if}
    {#if plan.parts.length}<label class="row file">Part of <select value={doc.part ?? ""} disabled={busy} onchange={e => { const part = e.currentTarget.value || null, id = doc!.id; void change(() => api.designPlanFile(project.id, { doc: id }, part)); }}><option value="">No part yet</option>{#each nodes as n (n.part.id)}<option value={n.part.id}>{"\u2003".repeat(n.path.length)}{n.part.title}</option>{/each}</select></label>{/if}
    {#if doc.cards.length}<p class="row wrap">For {#each doc.cards as n}<button class="chip" onclick={() => oncard(n)} disabled={!card(n)}>{card(n)?.title ?? "#" + n}</button>{/each}</p>{/if}
    {#if problem}<p class="warn">{problem}</p>{:else if text === null}<p class="muted">Opening…</p>{:else}<div class="text"><Markdown {text} projectId={project.id} /></div>{/if}
  </article>
{:else}
  <div class="row wrap head"><p class="muted grow">The coordinator and its workers write these as features get planned and built, and check them again once the work is completed. You can edit any of them.</p>{#if plan.docs.length > 1}<input class="find" type="text" bind:value={q} placeholder="Find a doc" aria-label="Find a doc" />{/if}<button onclick={() => (open = "new")}>New doc</button></div>
  {#if unsaved.length}<h3>Not saved yet</h3>
    <ul>{#each unsaved as [id, d] (id)}<li><button onclick={() => (open = id)}><span class="name"><strong>{d.title.trim() || "New doc"}</strong><small>{id.startsWith("new") ? "A new doc" : "Changes to a doc"}</small></span><span class="warn">Go on writing</span></button></li>{/each}</ul>{/if}
  {#each groups as g (g.id)}
    {#if g.id || g.name}<h3>{g.id ? trail(g.docs[0]) : g.name}</h3>{/if}
    <ul>{#each g.docs as d (d.id)}<li><button onclick={() => (open = d.id)}><span class="name"><strong>{d.title}</strong><small>{d.cards.map(n => card(n)?.title ?? "#" + n).join(", ") || "Not linked to a card"}</small></span>
      <span class:warn={d.behind !== null}>{d.behind !== null ? `To be checked: #${d.behind} was completed` : "Up to date"}</span><span class="muted">Version {d.version}, {ago(d.updated_at, now)}</span></button></li>{/each}</ul>
  {:else}<p class="muted">{plan.docs.length ? "Nothing matches." : "No design docs yet."}</p>{/each}
{/if}

<style>
  button, select, input[type="text"] { min-height: 38px; border-radius: 10px; }
  .row { display: flex; align-items: center; gap: 8px; }
  .wrap { flex-wrap: wrap; }
  .grow { flex: 1 1 320px; }
  span.grow { flex: 1; }
  .head p { margin: 0; max-width: 70ch; }
  .head { justify-content: space-between; margin-bottom: 14px; }
  select { width: auto; max-width: 100%; }
  .find { flex: 0 1 220px; }
  .file { margin-bottom: 10px; }
  h3 { margin: 20px 4px 8px; font-size: 15px; }
  ul { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: 14px; overflow: hidden; background: var(--surface); }
  li + li { border-top: 1px solid var(--border); }
  li button { display: grid; grid-template-columns: minmax(0, 1.6fr) minmax(0, 1fr) auto; gap: 20px; align-items: center; width: 100%; padding: 13px 18px; text-align: left; border: none; border-radius: 0; background: none; }
  li button:focus-visible { outline-offset: -3px; }
  .name strong { font-weight: 600; }
  .name small { display: block; color: var(--muted); font-size: 13px; }
  article { max-width: 860px; margin: 0 auto; }
  .text { padding: 26px 32px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); font-size: 16px; line-height: 1.65; }
  .chip { min-height: 30px; padding: 0 12px; border-radius: 999px; font-size: 14px; }
  .note { padding: 10px 16px; border-radius: 10px; background: var(--code-bg); }
  .warn { color: var(--warn); }
  .edit { display: grid; gap: 12px; max-width: 860px; margin: 0 auto; }
  .edit label { display: grid; gap: 4px; }
  textarea { font-family: var(--mono); font-size: 14px; line-height: 1.55; }
  @container (max-width: 820px) { li button { grid-template-columns: minmax(0, 1fr); gap: 2px; } .text { padding: 18px 16px; } }
</style>
