<script lang="ts">
  // One set of relations of a record. Long groups open in steps.
  import Basis from "../../lib/design/Basis.svelte";
  import { capital, type Section } from "../../lib/design/encyclopedia";
  import type { Studio } from "../../lib/design/studio.svelte";
  let { studio, section }: { studio: Studio; section: Section } = $props();
  const page = (id: string) => studio.snapshot?.pages.some(p => p.id === id);
  const opens = (id: string) => studio.byId.has(id) || page(id) || studio.snapshot?.media.some(m => m.id === id);
  const FEW = 6;
  let shown = $state<Record<string, number>>({});
</script>

<section aria-label={section.title} class:apart={section.key === "possible"}>
  <h3>{section.title}</h3>
  {#if section.intro}<p class="muted">{section.intro}</p>{/if}
  {#if section.empty}<p class="muted">{section.empty}</p>{/if}
  {#each section.groups as g (g.title)}
    {@const many = shown[g.title] ?? FEW}
    {#if g.title}<h4>{g.title}</h4>{/if}
    <ul>
      {#each g.items.slice(0, many) as r, i (r.id + i)}
        <li>
          <button disabled={!opens(r.id)} onclick={() => studio.openId(r.id)}>
            <span class="t">{studio.title(r.id)}{#if r.count}<span class="muted">&ensp;× {r.count}</span>{/if}</span>
            <span class="muted">{[r.kind ? capital(r.kind) : page(r.id) ? "Page" : opens(r.id) ? "Picture" : "Not in these files", r.basis === "name" && r.note?.startsWith("Matched by") ? "" : r.note].filter(Boolean).join(" · ")}</span>
          </button>
          <Basis basis={r.basis} state={r.basis === "source" ? r.state : undefined} />
        </li>
      {/each}
    </ul>
    {#if g.items.length > many}<button class="ghost" onclick={() => (shown[g.title] = many + 50)}>Show {Math.min(50, g.items.length - many)} more of {g.items.length}</button>{/if}
  {/each}
</section>

<style>
  section { min-width: 0; }
  section.apart { border: 1px dashed var(--border); border-radius: 14px; padding: 14px 16px; }
  h3 { font-size: 17px; margin: 0 0 6px; }
  h4 { font-size: 14px; font-weight: 600; margin: 12px 0 2px; color: var(--muted); }
  p { font-size: 15px; line-height: 1.55; margin: 0 0 6px; }
  ul { list-style: none; margin: 0; padding: 0; }
  li { display: flex; align-items: center; gap: 12px; border-bottom: 1px solid var(--border); }
  li:last-child { border-bottom: none; }
  li button { flex: 1; min-width: 0; display: grid; gap: 1px; text-align: left; border: none; background: transparent; padding: 9px 6px; margin-left: -6px; border-radius: 8px; opacity: 1; white-space: normal; }
  .t { font-size: 15.5px; font-weight: 550; }
  button > .muted { font-size: 14px; }
</style>
