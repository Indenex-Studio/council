<script lang="ts">
  // The page of one record. Its parts are places, so Council's Back button returns to them.
  import Basis from "../../lib/design/Basis.svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import { capital, gaps, sections } from "../../lib/design/encyclopedia";
  import { makersOf, needsOf, productsOf } from "../../lib/design/trace";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { DesignRecord, SourceRef } from "../../lib/design/types";
  import EncyclopediaCompare from "./EncyclopediaCompare.svelte";
  import EncyclopediaLinks from "./EncyclopediaLinks.svelte";
  import EncyclopediaRaw from "./EncyclopediaRaw.svelte";
  import EncyclopediaTrace from "./EncyclopediaTrace.svelte";
  let { studio, record }: { studio: Studio; record: DesignRecord } = $props();

  const makeable = $derived(record.kind === "recipe" || makersOf(studio, record.id).length > 0);
  const parts = $derived([["", "About"], ["trace", "Trace"], ...(makeable ? [["materials", "Raw materials"]] : []), ["compare", "Compare"]]);
  const part = $derived(parts.some(([id]) => id === studio.place.anchor) ? studio.place.anchor! : "");
  const open = (anchor: string) => studio.go({ tab: "encyclopedia", subject: record.id, anchor: anchor || undefined });

  const media = $derived.by(() => {
    const all = studio.snapshot?.media ?? [];
    return all.filter(m => record.media?.includes(m.id) || m.records?.includes(record.id));
  });
  const relations = $derived(sections(studio, record));
  const main = $derived(relations.filter(s => s.key !== "possible"));
  const possible = $derived(relations.find(s => s.key === "possible"));
  const needs = $derived(record.kind === "recipe" ? needsOf(studio, record.id) : null);
  const made = $derived(record.kind === "recipe" ? productsOf(studio, record.id) : []);
  const unlisted = $derived(gaps(studio, record));
  const quests = $derived((studio.snapshot?.quests ?? []).filter(q => q.nodes.some(n => n.records?.includes(record.id))));
  // Only a shared name, so it is said to be one.
  const pages = $derived((studio.snapshot?.pages ?? []).filter(p => record.title.length > 3 && (p.title + "\n" + p.markdown).toLocaleLowerCase().includes(record.title.toLocaleLowerCase())).slice(0, 6));
  const line = $derived([capital(record.kind), record.profession, record.rarity && capital(record.rarity), record.location].filter(Boolean).join(" · "));
  const from = (s?: SourceRef) => s ? `${s.path}${s.anchor ? ", " + s.anchor : ""}, ${s.revision}` : "";
  const setup = $derived([["Station", record.station], ["Tool", record.tool], ["Minigame", record.minigame], ["Rank", record.rank], ["Profession", record.profession]] as const);
</script>

<nav class="crumbs" aria-label="Encyclopedia">
  <button class="ghost" onclick={() => studio.go({ tab: "encyclopedia" })}>All records</button>
  <button class="ghost" onclick={() => studio.go({ tab: "encyclopedia" })}>← All records</button>
</nav>

<header class:pictured={media.length > 0 && !part}>
  <div>
    <h2>{record.title}</h2>
    <p class="line">{line}</p>
    <p class="line">{#if record.state}<Basis state={record.state} source={record.source} />{:else}No source says whether this is in the game.{/if}</p>
    {#if record.summary}<p class="summary">{record.summary}</p>{/if}
    <div class="parts" role="group" aria-label="Parts of this page">
      {#each parts as [id, name]}<button aria-pressed={part === id} onclick={() => open(id)}>{name}</button>{/each}
    </div>
  </div>
  {#if media.length && !part}
    <figure>
      <button class="hero" aria-label={`Open the picture “${media[0].title}”`} onclick={() => studio.openId(media[0].id)}><Picture {studio} media={media[0]} /></button>
      {#if media.length > 1}
        <div class="others">{#each media.slice(1, 5) as m (m.id)}<button aria-label={`Open the picture “${m.title}”`} onclick={() => studio.openId(m.id)}><Picture {studio} media={m} /></button>{/each}</div>
      {/if}
      <figcaption>{media[0].title}. {media[0].role === "concept" ? "Concept art, not a picture of the game." : `${capital(media[0].role)} from the game.`}</figcaption>
    </figure>
  {/if}
</header>

{#if part === "trace"}<EncyclopediaTrace {studio} {record} />
{:else if part === "materials"}<EncyclopediaRaw {studio} {record} />
{:else if part === "compare"}<EncyclopediaCompare {studio} {record} />
{:else}
  {#if record.kind === "recipe"}
    <section class="recipe" aria-label="Recipe">
      <div>
        <h3>Ingredients</h3>
        {#if !needs}<p class="muted">The files don't state the ingredients.</p>
        {:else if !needs.length}<p class="muted">None.</p>
        {:else}
          <table>
            <thead><tr><th scope="col">Ingredient</th><th scope="col">Amount</th><th scope="col">Quality weight</th></tr></thead>
            <tbody>
              {#each needs as n}
                <tr>
                  <td>{#if n.record && studio.byId.has(n.record)}<button class="link" onclick={() => studio.openId(n.record!)}>{n.name}</button>{:else}{n.name} <span class="muted">(no page)</span>{/if}</td>
                  <td>{n.count ?? "Not known"}</td><td>{n.qualityWeight ?? "Not known"}</td>
                </tr>
              {/each}
            </tbody>
          </table>
          <p class="muted hint">Quality weight is how much an ingredient counts towards the quality of the result. It isn't how heavy the item is.</p>
        {/if}
      </div>
      <div>
        <h3>Result</h3>
        {#each made as e (e.to)}
          <p class="made"><button class="link" disabled={!studio.byId.has(e.to)} onclick={() => studio.openId(e.to)}>{studio.title(e.to)}</button> <Basis basis={e.basis} /></p>
          <p class="muted hint">{(e.count ?? record.yield) !== undefined ? `One run makes ${e.count ?? record.yield}.` : "The files don't say how many one run makes."}</p>
        {:else}<p class="muted">The files don't name what it makes.</p>{/each}
        <dl>{#each setup as [name, value]}<div><dt>{name}</dt><dd class:muted={value === undefined}>{value ?? "Not known"}</dd></div>{/each}</dl>
      </div>
    </section>
  {/if}

  <div class="columns">{#each main as s (s.key)}<EncyclopediaLinks {studio} section={s} />{/each}</div>
  {#if possible}<div class="wide"><EncyclopediaLinks {studio} section={possible} /></div>{/if}

  <section class="wide" aria-label="The chain around it">
    <EncyclopediaTrace {studio} {record} short onfull={() => open("trace")} />
  </section>

  <div class="columns">
    <section aria-label="Known facts">
      <h3>Known facts</h3>
      {#if record.facts?.length}
        <dl>{#each record.facts as f}<div><dt>{f.label}</dt><dd>{f.value} <Basis basis={f.basis} source={f.source} />{#if f.source}<small>{from(f.source)}</small>{/if}</dd></div>{/each}</dl>
      {:else}<p class="muted">The files state no further facts.</p>{/if}
      <p class="muted hint">This page comes from {from(record.source)}.</p>
    </section>
    {#if record.missing?.length || unlisted.length}
      <section aria-label="What is missing">
        <h3>What is missing</h3>
        {#if record.missing?.length}<p class="muted">The design files list as open:</p><ul>{#each record.missing as m}<li>{m}</li>{/each}</ul>{/if}
        {#if unlisted.length}<p class="muted">Council also found nothing about:</p><ul>{#each unlisted as m}<li>{m}</li>{/each}</ul>{/if}
      </section>
    {/if}
    {#if quests.length}
      <section aria-label="In quest drafts"><h3>Appears in these quests</h3>{#each quests as q (q.id)}<p class="made"><button class="link" onclick={() => studio.openId(q.id)}>{q.title}</button> <Basis basis={q.basis} state={q.basis === "source" ? q.state : undefined} /></p>{/each}</section>
    {/if}
    {#if pages.length}
      <section aria-label="Pages that name it"><h3>Pages that name it</h3>{#each pages as p (p.id)}<p class="made"><button class="link" onclick={() => studio.openId(p.id)}>{p.title}</button></p>{/each}<p class="muted hint">Found by name only.</p></section>
    {/if}
  </div>
{/if}

<style>
  .crumbs { display: flex; gap: 4px; margin: -8px 0 10px -10px; color: var(--muted); }
  header { display: grid; gap: 28px; margin-bottom: 28px; }
  h2 { font-size: 30px; line-height: 1.2; margin: 0 0 8px; overflow-wrap: anywhere; }
  .line { font-size: 15px; color: var(--muted); margin: 0 0 4px; }
  .summary { font-size: 17px; line-height: 1.6; margin: 16px 0 0; max-width: 56ch; }
  .parts { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 22px; }
  .parts button { border-radius: 12px; min-height: 38px; padding: 0 16px; font-size: 15px; }
  .parts button[aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); border-color: transparent; }
  figure { margin: 0; min-width: 0; }
  figure button { padding: 0; overflow: hidden; border-radius: 16px; display: block; }
  .hero { width: 100%; aspect-ratio: 16 / 10; }
  .others { display: flex; gap: 8px; margin-top: 8px; }
  .others button { width: 92px; height: 64px; border-radius: 10px; }
  figcaption { font-size: 14px; color: var(--muted); margin-top: 8px; }
  h3 { font-size: 17px; margin: 0 0 6px; }
  p { font-size: 15px; line-height: 1.55; margin: 0 0 6px; }
  .hint { font-size: 14px; }
  .columns { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(300px, 100%), 1fr)); gap: 32px 40px; align-items: start; }
  .wide { margin: 32px 0; }
  .recipe { display: grid; grid-template-columns: 3fr 2fr; gap: 24px 40px; margin-bottom: 32px; padding: 20px 22px; background: var(--surface); border: 1px solid var(--border); border-radius: 16px; }
  table { width: 100%; border-collapse: collapse; font-size: 15px; margin-bottom: 10px; }
  th { text-align: left; font-size: 14px; color: var(--muted); font-weight: 500; }
  th, td { padding: 8px 12px 8px 0; border-bottom: 1px solid var(--border); }
  .link { border: none; background: none; padding: 2px 0; font-weight: 600; text-align: left; white-space: normal; text-decoration: underline; text-decoration-color: var(--border); text-underline-offset: 4px; }
  .link:hover:not(:disabled) { background: none; text-decoration-color: var(--accent); }
  .made { font-size: 16px; margin: 0; }
  dl { margin: 10px 0; }
  dl div { display: flex; justify-content: space-between; gap: 16px; padding: 7px 0; border-bottom: 1px solid var(--border); font-size: 15px; }
  dl div:last-child { border-bottom: none; }
  dt { color: var(--muted); } dd { margin: 0; text-align: right; }
  dd small { display: block; font-size: 13px; color: var(--muted); overflow-wrap: anywhere; }
  ul { margin: 0 0 12px; padding-left: 20px; font-size: 15px; line-height: 1.7; }
  @container (min-width: 760px) { header.pictured { grid-template-columns: minmax(0, 1fr) minmax(280px, 42%); align-items: center; } }
  @container (max-width: 620px) { .recipe { grid-template-columns: 1fr; padding: 16px; } h2 { font-size: 25px; } .summary { font-size: 16px; } }
</style>
