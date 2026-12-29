<script lang="ts" module>
  export interface Filters { text: string; system: string; state: string; owner: string; topic: string }
  const none: Filters = { text: "", system: "", state: "", owner: "", topic: "" };
  const CHUNK = 60;
</script>
<script lang="ts">
  // The design pages: a list to browse, and one page to read or compare with another stored version.
  import { tick } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { EvidenceState, Page } from "../../lib/design/types";
  import Basis from "../../lib/design/Basis.svelte";
  import { fold, plain, sections } from "../../lib/design/search";
  import PageReader from "./PageReader.svelte";
  let { studio }: { studio: Studio; project: Project } = $props();
  const STATES: [EvidenceState, string][] = [["proposal", "Proposal"], ["implemented", "In the code"], ["playtest", "In playtest"], ["released", "Released"]];

  const pages = $derived(studio.snapshot?.pages ?? []);
  const page = $derived(studio.place.subject ? pages.find(p => p.id === studio.place.subject) : undefined);

  // svelte-ignore state_referenced_locally
  let filters = $state<Filters>({ ...none, ...studio.recall<Partial<Filters>>("library.filters", {}) });
  let shown = $state(CHUNK);
  function keep() { studio.remember("library.filters", filters); shown = CHUNK; }
  const active = $derived(Object.values(filters).some(v => v.trim()));

  /** What each page is about, from the records it is connected to. */
  const topics = $derived.by(() => {
    const about = new Map<string, Set<string>>();
    const add = (id: string, key: string, value?: string) => {
      if (!value) return;
      if (!about.has(id)) about.set(id, new Set());
      about.get(id)!.add(key + ":" + value);
    };
    const paths = new Map(pages.map(p => [p.path, p.id])), ids = new Set(pages.map(p => p.id));
    const link = (id: string, record?: string) => {
      const r = studio.record(record);
      if (!r) return;
      add(id, "Profession", r.kind === "profession" ? r.title : r.profession);
      add(id, "Place", r.kind === "place" || r.kind === "dungeon" ? r.title : r.location);
      if (r.kind === "material") add(id, "Material", r.title);
    };
    for (const r of studio.snapshot?.records ?? []) { const id = paths.get(r.source.path); if (id) link(id, r.id); }
    for (const e of studio.snapshot?.edges ?? []) { if (ids.has(e.from)) link(e.from, e.to); if (ids.has(e.to)) link(e.to, e.from); }
    return about;
  });
  const topicNames = $derived.by(() => {
    const by = new Map<string, Set<string>>();
    for (const set of topics.values()) for (const t of set) { const [k, ...v] = t.split(":"); if (!by.has(k)) by.set(k, new Set()); by.get(k)!.add(v.join(":")); }
    return [...by].map(([k, v]) => [k, [...v].sort((a, b) => a.localeCompare(b))] as const).sort((a, b) => a[0].localeCompare(b[0]));
  });
  const values = (key: "system" | "owner") => [...new Set(pages.flatMap(p => p[key] ? [p[key]] : []))].sort((a, b) => a.localeCompare(b));
  const systems = $derived(values("system"));
  const owners = $derived(values("owner"));
  const states = $derived(STATES.filter(([s]) => pages.some(p => p.state === s)));

  const cards = $derived(pages.map(p => {
    const text = plain(p.markdown);
    const first = sections(p.markdown, p.headings).find(s => s.text)?.text ?? "";
    return { page: p, find: fold(`${p.title} ${p.id} ${p.path} ${text}`), first: first.length > 170 ? first.slice(0, 169).trimEnd() + "…" : first };
  }));
  const found = $derived.by(() => {
    const words = fold(filters.text).split(/\s+/).filter(Boolean);
    return cards.filter(({ page: p, find }) => words.every(w => find.includes(w)) && (!filters.system || p.system === filters.system) && (!filters.owner || p.owner === filters.owner)
      && (!filters.state || (filters.state === "none" ? !p.state : p.state === filters.state)) && (!filters.topic || topics.get(p.id)?.has(filters.topic)))
      .sort((a, b) => (a.page.system ?? "\uffff").localeCompare(b.page.system ?? "\uffff") || Number(!!b.page.pinned) - Number(!!a.page.pinned) || a.page.title.localeCompare(b.page.title));
  });
  const groups = $derived.by(() => {
    const out: { name: string; cards: typeof found }[] = [];
    for (const c of found.slice(0, shown)) {
      const name = c.page.system ?? "Other pages";
      if (out.at(-1)?.name === name) out.at(-1)!.cards.push(c); else out.push({ name, cards: [c] });
    }
    return out;
  });
  const day = (p: Page) => p.date && !Number.isNaN(Date.parse(p.date)) ? new Date(p.date).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric", timeZone: "UTC" }) : p.date;

  // Back in the list, focus returns to the page that was open.
  let list = $state<HTMLElement>();
  function leave(id: string) {
    studio.go({ tab: "library" });
    void tick().then(() => list?.querySelector<HTMLElement>(`[data-page="${CSS.escape(id)}"]`)?.focus({ preventScroll: true }));
  }
</script>

{#if page}
  {#key page.id}<PageReader {studio} {page} onleave={() => leave(page.id)} />{/key}
{:else}
  <div class="library" bind:this={list}>
    <h2>Library</h2>
    {#if studio.place.subject}<p class="lost">“{studio.place.subject}” isn't among the pages of this version. It may have been renamed or removed.</p>{/if}
    {#if !pages.length}
      <p class="muted">This version has no design pages. Markdown files in the imported folder show up here.</p>
    {:else}
      <div class="filters" role="search" aria-label="Filter the pages">
        <input type="text" aria-label="Filter by words" placeholder="Filter by words" bind:value={filters.text} oninput={keep} />
        {#if systems.length > 1}<select aria-label="System" bind:value={filters.system} onchange={keep}><option value="">Every system</option>{#each systems as s}<option>{s}</option>{/each}</select>{/if}
        {#if states.length}<select aria-label="State" bind:value={filters.state} onchange={keep}><option value="">Every state</option>{#each states as [id, name]}<option value={id}>{name}</option>{/each}{#if pages.some(p => !p.state)}<option value="none">State not given</option>{/if}</select>{/if}
        {#if owners.length}<select aria-label="Owner" bind:value={filters.owner} onchange={keep}><option value="">Every owner</option>{#each owners as o}<option>{o}</option>{/each}</select>{/if}
        {#if topicNames.length}<select aria-label="Profession, material or place" bind:value={filters.topic} onchange={keep}><option value="">Every topic</option>{#each topicNames as [kind, names]}<optgroup label={kind}>{#each names as n}<option value="{kind}:{n}">{n}</option>{/each}</optgroup>{/each}</select>{/if}
      </div>
      <p class="muted count" role="status">{found.length === pages.length ? `${pages.length} ${pages.length === 1 ? "page" : "pages"}` : `${found.length} of ${pages.length} pages`}{#if active} <button class="ghost" onclick={() => { filters = { ...none }; keep(); }}>Show all</button>{/if}</p>
      {#each groups as g (g.name)}
        <section aria-label={g.name}>
          <h3>{g.name}</h3>
          {#each g.cards as { page: p, first } (p.id)}
            <button class="page-row" data-page={p.id} onclick={() => studio.go({ tab: "library", subject: p.id })}>
              <span class="title">{p.title}{#if p.pinned}<span class="pin">Pinned</span>{/if}</span>
              {#if first}<span class="first">{first}</span>{/if}
              <span class="meta"><Basis state={p.state} />{#if p.owner}<span>{p.owner}</span>{/if}{#if p.date}<span>{day(p)}</span>{/if}</span>
            </button>
          {/each}
        </section>
      {/each}
      {#if found.length > shown}<button onclick={() => (shown += CHUNK)}>Show {Math.min(CHUNK, found.length - shown)} more</button>{/if}
      {#if !found.length}<p>No page fits these filters.</p>{/if}
    {/if}
  </div>
{/if}

<style>
  .library { container-type: inline-size; max-width: 860px; margin: 0 auto; }
  h2 { font-size: 26px; margin: 0 0 16px; }
  h3 { font-size: 15px; font-weight: 600; color: var(--muted); margin: 32px 0 6px; }
  .filters { display: flex; flex-wrap: wrap; gap: 8px; }
  .filters input { flex: 1 1 220px; }
  .filters select { flex: 0 1 auto; width: auto; max-width: 200px; }
  .filters input, .filters select { min-height: 40px; border-radius: 10px; font-size: 15px; padding: 0 12px; }
  .count { margin: 12px 0 0; min-height: 30px; }
  .page-row { display: block; width: calc(100% + 32px); margin: 0 -16px; text-align: left; border: none; background: none; border-radius: 12px; padding: 14px 16px; }
  .page-row + .page-row { margin-top: 2px; }
  .title { display: block; font-size: 18px; font-weight: 600; line-height: 1.35; }
  .pin { font-size: 13px; font-weight: 400; color: var(--muted); margin-left: 10px; }
  .first { display: block; font-size: 15px; line-height: 1.6; color: var(--muted); margin-top: 4px; max-width: 72ch; overflow-wrap: anywhere; }
  .meta { display: flex; flex-wrap: wrap; gap: 4px 16px; align-items: baseline; margin-top: 7px; font-size: 13.5px; color: var(--muted); }
  .lost { padding: 12px 16px; background: var(--code-bg); border-radius: 10px; }
  @container (max-width: 700px) {
    .filters input { flex-basis: 100%; }
    .filters select { flex: 1 1 120px; max-width: none; }
  }
  @container (max-width: 480px) {
    .filters input { font-size: 16px; }
    .page-row { width: calc(100% + 20px); margin: 0 -10px; padding: 14px 10px; }
  }
</style>
