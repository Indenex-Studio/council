<script lang="ts">
  // Quests as steps and choices: the map, what is wrong with it, and a walk through it.
  import type { Project } from "../../lib/api.svelte";
  import Basis from "../../lib/design/Basis.svelte";
  import Graph from "../../lib/design/Graph.svelte";
  import { begin, check, conditionText, flagName, index, KINDS, layout, take, undo, type Step } from "../../lib/design/quests";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { QuestLink } from "../../lib/design/types";
  import QuestPlay from "./QuestPlay.svelte";

  let { studio, project }: { studio: Studio; project: Project } = $props();
  const quests = $derived(studio.snapshot?.quests ?? []);
  // svelte-ignore state_referenced_locally
  let last = $state(studio.recall("quests.open", ""));
  const quest = $derived(quests.find(q => q.id === studio.place.subject) ?? quests.find(q => q.id === last) ?? quests[0]);
  const ix = $derived(quest && index(quest));
  const at = $derived(quest && layout(quest));
  const problems = $derived(quest ? check(quest) : []);
  const wrong = $derived(problems.filter(p => p.level === "problem")), hints = $derived(problems.filter(p => p.level === "note"));
  // Quests and dungeons that only exist as a record.
  const bare = $derived.by(() => {
    const drawn = new Set(quests.flatMap(q => [q.id, ...q.nodes.flatMap(n => n.records ?? [])]));
    return (studio.snapshot?.records ?? []).filter(r => (r.kind === "quest" || r.kind === "dungeon") && !drawn.has(r.id));
  });
  let limit = $state(40);

  // svelte-ignore state_referenced_locally
  let view = $state<"map" | "list">(studio.recall("quests.view", "map"));
  // A walk belongs to one quest and starts over with another. Imported quests may have changed as well.
  let walk = $state.raw<{ quest: unknown; path: Step[] } | null>(null);
  const path = $derived(walk && walk.quest === quest ? walk.path : quest && ix ? begin(quest, ix) : null);
  const go = (next: Step[]) => { walk = { quest, path: next }; picked = null; };
  let picked = $state<string | null>(null);
  const selected = $derived(picked && ix?.nodes.has(picked) ? picked : path?.at(-1)?.node ?? null);
  const visited = $derived(new Set(path?.map(s => s.node)));
  const walked = $derived(new Set(path?.map(s => s.link)));
  const needs = (l: QuestLink) => (l.requires ?? []).map(conditionText);
  const short = (s: string | undefined) => s && s.length > 24 ? s.slice(0, 22).trimEnd() + "…" : s;
  // Keeps the current step in view without moving the page.
  let map = $state<HTMLElement>();
  $effect(() => {
    void selected;
    const box = map?.querySelector<HTMLElement>(".scroll"), step = box?.querySelector<HTMLElement>("[aria-current]");
    if (box && step) box.scrollLeft = step.offsetLeft - (box.clientWidth - step.offsetWidth) / 2;
  });
  const open = (id: string) => { last = id; picked = null; studio.remember("quests.open", id); studio.go({ tab: "quests", subject: id }); };
  function choose(v: "map" | "list") { view = v; studio.remember("quests.view", v); }
</script>

<h2>Quests</h2>
<p class="lead">Steps, choices and conditions. Walk through a quest here before anyone builds it. This preview changes nothing in the game.</p>

{#if quest && ix && at}
  {#if quests.length > 1}
    <label class="which"><span class="muted">Quest</span><select value={quest.id} onchange={e => open(e.currentTarget.value)}>{#each quests as q (q.id)}<option value={q.id}>{q.title}</option>{/each}</select></label>
  {/if}
  <h3 class="title">{quest.title} <Basis basis={quest.basis} state={quest.state} /></h3>
  {#if quest.summary}<p class="summary">{quest.summary}</p>{/if}

  <section aria-label="Walk through it">
    {#if path}<QuestPlay {studio} {ix} {path} onchoose={l => go(take(ix, path, l))} onundo={() => go(undo(path))} onrestart={() => go(begin(quest, ix)!)} />
    {:else}<p>This quest can't be walked through, as its first step is missing.</p>{/if}
  </section>

  <section>
    <div class="bar"><h3>All steps</h3><div role="group" aria-label="Show steps as"><button aria-pressed={view === "map"} onclick={() => choose("map")}>Map</button><button aria-pressed={view === "list"} onclick={() => choose("list")}>List</button></div></div>
    {#if view === "map"}
      <div class="map" bind:this={map}>
        <Graph label="Steps of {quest.title}. The list shows the choices between them." width={168} gap={132} {selected} onselect={id => (picked = id)}
          nodes={[...ix.nodes.values()].map(n => ({ id: n.id, title: n.title, note: KINDS[n.kind] + (n.requires?.length ? ". " + n.requires.map(conditionText).join(", ") : ""), ...at.get(n.id)!, tone: visited.has(n.id) ? "done" as const : "plain" as const }))}
          links={quest.links.map(l => ({ from: l.from, to: l.to, label: short(needs(l).join(", ") || l.label), dashed: !!l.requires?.length, tone: walked.has(l) ? "main" as const : "plain" as const }))} />
      </div>
      <p class="muted small-text">Your walk is filled in. A dashed line has a condition, which is written on it. Choose a step to read it.</p>
      {#if selected}
        {@const n = ix.nodes.get(selected)!}
        <div class="detail"><h4>{n.title} <span class="muted">{KINDS[n.kind]}</span></h4>{@render step(n.id)}</div>
      {/if}
    {:else}
      <ol class="list">{#each ix.nodes.values() as n (n.id)}<li><h4>{n.title} <span class="muted">{KINDS[n.kind]}{visited.has(n.id) ? ", on your walk" : ""}</span></h4>{@render step(n.id)}</li>{/each}</ol>
    {/if}
  </section>

  <section>
    <h3>Check</h3>
    {#if !wrong.length && !hints.some(p => p.partial)}<p class="fine">Every step can be reached, and every way leads to an ending.</p>{/if}
    <ul class="problems">
      {#each wrong as p}<li class="wrong">{p.text}{#if p.nodes[0] && ix.nodes.has(p.nodes[0])} <button onclick={() => { picked = p.nodes[0]; choose("map"); }}>Show the step</button>{/if}</li>{/each}
      {#each hints as p}<li class="muted">{p.text}</li>{/each}
    </ul>
  </section>
{:else if !bare.length}
  <p>No quests came with these files. {project.name} can still use every other part of the studio.</p>
{/if}

{#if bare.length}
  <section>
    <h3>Without steps</h3>
    <p class="muted">The files name these quests and dungeons, but no steps are recorded for them.</p>
    <ul class="bare">{#each bare.slice(0, limit) as r (r.id)}<li><button class="link" onclick={() => studio.openId(r.id)}>{r.title}</button> <span class="muted">{r.kind}{r.location ? ", " + r.location : ""}</span> <Basis state={r.state} /></li>{/each}</ul>
    {#if bare.length > limit}<button onclick={() => (limit += 40)}>Show {Math.min(40, bare.length - limit)} more</button>{/if}
  </section>
{/if}

{#snippet step(id: string)}
  {@const n = ix!.nodes.get(id)!}
  <p>{n.text ?? "No text yet."}</p>
  {#if n.requires?.length || n.sets?.length}<p class="muted">{[...(n.requires ?? []).map(conditionText), ...(n.sets ?? []).map(f => `Gives “${flagName(f)}”`)].join(". ")}.</p>{/if}
  {#if n.records?.length}<p>{#each n.records as r}{#if studio.record(r)}<button class="link" onclick={() => studio.openId(r)}>{studio.title(r)}</button>{:else}<span class="muted">{r} (not in the files)</span>{/if} {/each}</p>{/if}
  {@const links = ix!.out.get(id) ?? []}
  {#if links.length}<ul class="ways">{#each links as l}<li>{l.label ?? "Goes on"} <span class="muted">to {ix!.nodes.get(l.to)!.title}{needs(l).length ? ". " + needs(l).join(", ") : ""}{l.sets?.length ? `. Gives ${l.sets.map(f => `“${flagName(f)}”`).join(", ")}` : ""}</span></li>{/each}</ul>
  {:else}<p class="muted">Nothing follows.</p>{/if}
{/snippet}

<style>
  h2 { font-size: 26px; margin: 0; }
  h3 { font-size: 18px; margin: 0 0 14px; }
  h4 { font-size: 16px; margin: 0; }
  h4 span { font-weight: 400; font-size: 14px; margin-left: 6px; }
  .lead { margin: 6px 0 24px; font-size: 15.5px; max-width: 65ch; }
  .title { font-size: 21px; margin: 0; }
  .summary { margin: 4px 0 18px; font-size: 15px; }
  .which { display: flex; align-items: center; gap: 12px; margin-bottom: 20px; max-width: 460px; }
  .which select { min-height: 40px; border-radius: 10px; }
  section { margin-top: 18px; }
  section + section { margin-top: 40px; }
  .bar { display: flex; justify-content: space-between; align-items: center; margin-bottom: 12px; }
  .bar h3 { margin: 0; }
  .bar button { min-height: 36px; border-radius: 10px; margin-left: 4px; }
  .bar [aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .map { border: 1px solid var(--border); border-radius: 16px; overflow: hidden; }
  .small-text { font-size: 13.5px; margin: 8px 0 0; }
  .detail { margin-top: 16px; padding: 18px 20px; border-radius: 14px; background: var(--surface); border: 1px solid var(--border); font-size: 15px; }
  .detail p, .list p { margin: 6px 0 0; line-height: 1.6; }
  .ways { margin: 10px 0 0; padding-left: 20px; }
  .list { list-style: none; margin: 0; padding: 0; font-size: 15px; }
  .list li h4 { padding: 0; }
  .list > li { padding: 16px 0; border-top: 1px solid var(--border); }
  .problems { margin: 0; padding: 0; list-style: none; display: grid; gap: 10px; font-size: 15px; }
  .wrong { padding-left: 14px; border-left: 3px solid var(--warn); }
  .wrong button { margin-left: 8px; }
  .fine { font-size: 15px; margin: 0 0 10px; }
  .bare { list-style: none; margin: 14px 0; padding: 0; display: grid; gap: 10px; }
  .link { border: none; background: none; padding: 0; margin-right: 6px; text-decoration: underline; text-underline-offset: 3px; text-decoration-color: var(--border); }
</style>
