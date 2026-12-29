<script lang="ts">
  // What is known about the thing that is open: where it comes from, what people wrote, and what it is connected to.
  import { tick } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import Basis from "../../lib/design/Basis.svelte";
  import { decisions, history, SCOPES, stands, VERDICTS } from "../../lib/design/decisions";
  import { ROLES, shortHash, size } from "../../lib/design/gallery";
  import { clock } from "../../lib/design/notes";
  import { flow, words } from "../../lib/design/trace";
  import { TABS, type Place, type Studio } from "../../lib/design/studio.svelte";
  import type { Basis as Sure, Edge, Entry } from "../../lib/design/types";
  let { studio }: { studio: Studio; project: Project } = $props();
  const uid = $props.id();

  const snapshot = $derived(studio.snapshot);
  const id = $derived(studio.place.subject ?? null);
  const record = $derived(studio.record(id));
  const page = $derived(record ? undefined : snapshot?.pages.find(p => p.id === id));
  const media = $derived(record || page ? undefined : snapshot?.media.find(m => m.id === id));
  const quest = $derived(record || page || media ? undefined : snapshot?.quests.find(q => q.id === id));
  const known = $derived(!!(record || page || media || quest));
  const evidence = $derived((record ?? page ?? quest)?.state);
  const kind = $derived(record ? record.kind[0]?.toUpperCase() + record.kind.slice(1) : page ? "Page" : media ? (media.kind === "video" ? "Video" : ROLES[media.role]) : quest ? "Quest" : "");
  const source = $derived(record?.source ?? (page ?? media ? { path: (page ?? media)!.path, revision: snapshot!.revision } : undefined));
  const version = $derived(source ? (source.revision === snapshot?.revision ? snapshot.label : studio.state.revisions.find(r => r.id === source.revision)?.label ?? source.revision) : "");

  // ---- notes. What is typed is kept per subject until it is saved, even when the window closes.
  // svelte-ignore state_referenced_locally
  let drafts = $state<Record<string, string>>(studio.recall("notes.drafts", {}));
  let editing = $state<string | null>(null);
  let removing = $state<string | null>(null);
  let busy = $state(false);
  let problem = $state<string | null>(null);
  let root: HTMLElement;
  const notes = $derived(id ? [...studio.entries("note", id)].sort((a, b) => b.created_at - a.created_at) : []);
  $effect(() => { void id; editing = removing = problem = null; });
  function draft(key: string, text: string | null) {
    if (text) drafts[key] = text; else delete drafts[key];
    studio.remember("notes.drafts", drafts);
  }
  async function save(key: string, note?: Entry<"note">) {
    const text = drafts[key], subject = id;
    if (!text?.trim() || !subject || busy) return;
    busy = true;
    problem = null;
    try {
      await studio.save("note", subject, { ...note?.data, text: text.trim() }, note?.id);
      if (drafts[key] === text) draft(key, null);
      if (note && editing === note.id) editing = null;
    } catch (e) { problem = `The note wasn't saved. Your text is still here. ${String(e)}`; }
    finally { busy = false; }
  }
  async function remove(note: Entry<"note">) {
    problem = null;
    try { await studio.remove(note.id); draft("edit:" + note.id, null); removing = null; } catch (e) { problem = `The note wasn't deleted. ${String(e)}`; }
  }
  async function edit(note: Entry<"note">) {
    editing = note.id;
    if (!drafts["edit:" + note.id]) draft("edit:" + note.id, note.data.text);
    await tick();
    root.querySelector<HTMLElement>(".editing textarea")?.focus();
  }
  const send = (e: KeyboardEvent, key: string, note?: Entry<"note">) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !e.isComposing) { e.preventDefault(); void save(key, note); } };
  const day = (ms: number) => new Date(ms).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" });

  // ---- decisions, work and connections
  const past = $derived(history(decisions(snapshot, studio.state.entries)));
  const decided = $derived(id ? past.list.filter(d => d.subject === id || d.record === id || d.media?.id === id) : []);
  const stage = $derived(id ? studio.entries("stage", id)[0] : undefined);
  const links = $derived.by(() => {
    if (!id) return [];
    const all = [...(snapshot?.delivery ?? []).filter(l => l.record === id).map(l => ({ url: l.url, note: l.note })), ...(stage?.data.links ?? []).map(url => ({ url, note: undefined as string | undefined }))];
    return all.filter((l, i) => all.findIndex(x => x.url === l.url) === i);
  });
  function linkName(url: string): string {
    const m = /^https:\/\/github\.com\/[^/]+\/([^/]+)\/(pull|issues|commit|releases\/tag)\/([^/?#]+)/.exec(url);
    if (!m) return url.replace(/^https?:\/\//, "");
    return `${{ pull: "Pull request", issues: "Issue", commit: "Commit", "releases/tag": "Release" }[m[2]]} ${m[2] === "commit" ? m[3].slice(0, 7) : m[3]} in ${m[1]}`;
  }
  interface Link { id: string; basis: Sure; count?: number; note?: string }
  const related = $derived.by(() => {
    const groups = new Map<string, Link[]>();
    const add = (name: string, link: Link) => {
      const list = groups.get(name);
      if (!list) groups.set(name, [link]); else if (!list.some(l => l.id === link.id)) list.push(link);
    };
    const edges = (list: Edge[] | undefined) => { for (const e of list ?? []) add(words(e.rel, flow(e)[0] === id ? "down" : "up"), { id: e.from === id ? e.to : e.from, basis: e.basis, count: e.count, note: e.note }); };
    if (id) { edges(studio.out.get(id)); edges(studio.in.get(id)); }
    for (const r of media?.records ?? []) add("Shows", { id: r, basis: "source" });
    for (const m of record?.media ?? []) add("Pictures", { id: m, basis: "source" });
    for (const r of new Set(quest?.nodes.flatMap(n => n.records ?? []))) add("In this quest", { id: r, basis: "source" });
    return [...groups];
  });
  let wide = $state<Record<string, boolean>>({});
  const recent = $derived(studio.place.tab === "home" ? [] : studio.recent.filter(p => p.subject && studio.title(p.subject) !== p.subject).slice(0, 6));
  const tabName = (p: Place) => TABS.find(([t]) => t === p.tab)?.[1];
</script>

<div class="inspector" bind:this={root}>
  {#if !id || !known}
    <h2>{id ? "Not in this version" : "Details"}</h2>
    {#if id}<p class="muted">“{id}” isn't in {snapshot?.label ?? "this version"}. Its notes and decisions are kept.</p>
    {:else}<p class="muted">Open an item, a page or a picture. Its source, notes, decisions and connections appear here.</p>{/if}
    {#if recent.length && !id}
      <section><h3>Opened recently</h3><ul>{#each recent as p (p.subject)}<li><button class="link" onclick={() => studio.go(p)}>{studio.title(p.subject!)}</button><span class="extra">{tabName(p)}</span></li>{/each}</ul></section>
    {/if}
  {:else}
    <p class="kind">{kind}</p>
    <h2>{studio.title(id)}</h2>
    {#if evidence}<p class="state"><Basis state={evidence} /> <span class="muted">as the files state it</span></p>
    {:else if !media}<p class="muted state">The files don't say whether this is in the game.</p>{/if}
  {/if}

  {#if id && (known || notes.length)}
    <section aria-label="Notes">
      <h3>Notes</h3>
      {#if known}
        <textarea rows="3" aria-label="New note" placeholder="Write a note" aria-describedby="{uid}-help" value={drafts[id] ?? ""} oninput={e => draft(id, e.currentTarget.value)} onkeydown={e => send(e, id)}></textarea>
        {#if drafts[id]}<div class="actions"><button class="primary" disabled={busy || !drafts[id].trim()} onclick={() => save(id)}>Save note</button><span class="muted" id="{uid}-help">or Ctrl+Enter</span></div>{/if}
      {/if}
      {#if problem}<div class="error-box" role="alert">{problem}</div>{/if}
      {#each notes as n (n.id)}
        <article class:editing={editing === n.id}>
          {#if editing === n.id}
            <textarea rows="4" aria-label="Edit note" value={drafts["edit:" + n.id] ?? ""} oninput={e => draft("edit:" + n.id, e.currentTarget.value)} onkeydown={e => send(e, "edit:" + n.id, n)}></textarea>
            <div class="actions"><button class="primary" disabled={busy || !drafts["edit:" + n.id]?.trim()} onclick={() => save("edit:" + n.id, n)}>Save</button><button class="ghost" onclick={() => { draft("edit:" + n.id, null); editing = null; }}>Cancel</button></div>
          {:else}
            <p class="note">{n.data.text}</p>
            <div class="by">{n.by}, {day(n.created_at)}{n.data.at === undefined ? "" : `, at ${clock(n.data.at)}`}{n.updated_at > n.created_at ? ", edited" : ""}</div>
            {#if removing === n.id}<div class="actions"><span>Delete this note?</span><button class="danger" onclick={() => remove(n)}>Delete</button><button class="ghost" onclick={() => (removing = null)}>Keep</button></div>
            {:else}<div class="tools"><button class="ghost" onclick={() => edit(n)}>{drafts["edit:" + n.id] ? "Continue editing" : "Edit"}</button><button class="ghost" onclick={() => (removing = n.id)}>Delete</button></div>{/if}
          {/if}
        </article>
      {/each}
    </section>
  {/if}

  {#if id && known}
    {#if record?.missing?.length}
      <section><h3>Not known</h3><ul class="plain">{#each record.missing as m}<li>{m}</li>{/each}</ul></section>
    {/if}

    <section aria-label="Decisions">
      <h3>Decisions</h3>
      {#each decided.slice(0, 4) as d (d.id)}
        <div class="decision" class:replaced={!stands(past, d)}>
          <strong>{VERDICTS[d.verdict]}</strong> <span class="muted">{SCOPES[d.scope]?.toLowerCase()}{stands(past, d) ? "" : ", replaced later"}</span>
          <p>{d.reason}</p>
          <div class="by">{d.by ?? "Name not given"}, {d.at ? day(d.at) : "from the files"}{media && d.media && d.media.sha256 !== media.sha256 ? ". It was about another version of this file." : ""}</div>
        </div>
      {:else}<p class="muted">None yet.</p>{/each}
      <button class="link" onclick={() => studio.go({ tab: "decisions", subject: id })}>{decided.length > 4 ? `See all ${decided.length} decisions` : "Open in Decisions"}</button>
    </section>

    {#if !page || stage || links.length}
      <section aria-label="Work">
        <h3>Work</h3>
        {#if stage}<p><strong>{stage.data.stage}</strong>{#if stage.data.review}, waiting for review{/if}{#if stage.data.blocked}<br />Blocked: {stage.data.blocked}{/if}<br /><span class="by">Set by {stage.by}, {day(stage.updated_at)}</span></p>{/if}
        {#if links.length}<ul>{#each links as l (l.url)}<li><span class="work" title={l.url}>{linkName(l.url)}</span>{#if l.note}<span class="extra">{l.note}</span>{/if}</li>{/each}</ul>{/if}
        {#if !stage && !links.length}<p class="muted">No linked work.</p>{/if}
        <button class="link" onclick={() => studio.go({ tab: "delivery", subject: id })}>Open in Delivery</button>
      </section>
    {/if}

    {#each related as [name, list] (name)}
      <section>
        <h3>{name}</h3>
        <ul>
          {#each wide[id + name] ? list : list.slice(0, 6) as l (l.id)}
            <li><button class="link" onclick={() => studio.openId(l.id)}>{studio.title(l.id)}</button>{#if l.count && l.count !== 1}<span class="extra">{l.count} pieces</span>{/if}{#if l.note}<span class="extra">{l.note}</span>{/if}<Basis basis={l.basis} /></li>
          {/each}
        </ul>
        {#if list.length > 6 && !wide[id + name]}<button class="link" onclick={() => (wide[id + name] = true)}>Show all {list.length}</button>{/if}
      </section>
    {/each}

    <section aria-label="Source">
      <h3>Source</h3>
      {#if source}
        <p class="path">{source.path}{#if record?.source.anchor}<br /><span class="muted">Entry {record.source.anchor}</span>{/if}</p>
        <p class="muted">{version}{#if snapshot?.date}<br />Snapshot of {snapshot.date}{/if}{#if source.commit}<br />Commit {source.commit.slice(0, 9)}{/if}{#if page?.owner ?? record?.owner}<br />Owner: {page?.owner ?? record?.owner}{/if}</p>
        {#if media}<p class="muted">{media.origin ?? "Origin not given"}<br />{size(media.bytes)}, fingerprint <span title={media.sha256}>{shortHash(media.sha256)}</span></p>{/if}
      {:else}<p class="muted">The file isn't named. {snapshot?.label}</p>{/if}
    </section>
  {/if}
</div>

<style>
  .inspector { font-size: 14.5px; line-height: 1.55; overflow-wrap: anywhere; }
  h2 { font-size: 19px; line-height: 1.3; margin: 0 0 6px; }
  h3 { font-size: 13.5px; font-weight: 600; color: var(--muted); margin: 0 0 7px; }
  section { margin-top: 26px; }
  p { margin: 0 0 6px; }
  .kind { color: var(--muted); margin: 0 0 2px; }
  .state :global(.basis) { font-size: 14px; }
  ul { list-style: none; padding: 0; margin: 0; }
  li { display: flex; flex-wrap: wrap; gap: 0 10px; align-items: baseline; padding: 4px 0; }
  .plain li { display: list-item; list-style: disc; margin-left: 18px; padding: 1px 0; }
  .link { border: none; background: none; padding: 2px 0; text-align: left; color: var(--accent); border-radius: 4px; overflow-wrap: anywhere; }
  .link:hover:not(:disabled) { background: none; text-decoration: underline; text-underline-offset: 3px; }
  .extra, .by { color: var(--muted); font-size: 13px; }
  textarea { resize: vertical; min-height: 76px; border-radius: 10px; padding: 9px 11px; font-size: 15px; line-height: 1.5; display: block; background: var(--bg); }
  textarea::placeholder { color: var(--muted); opacity: 1; }
  .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; margin-top: 8px; font-size: 13.5px; }
  article { margin-top: 14px; padding-top: 12px; border-top: 1px solid var(--border); }
  .note { white-space: pre-wrap; font-size: 15px; margin-bottom: 4px; }
  .tools { display: flex; gap: 4px; margin: 2px 0 0 -10px; }
  .tools button { padding: 3px 10px; font-size: 13px; color: var(--muted); }
  .error-box { margin-top: 10px; }
  .decision { margin-bottom: 12px; }
  .decision p { margin: 2px 0; }
  .replaced strong { font-weight: 500; }
  @container (max-width: 860px) {
    textarea { font-size: 16px; }
    .link { min-height: 32px; }
    .tools button { min-height: 36px; }
  }
</style>
