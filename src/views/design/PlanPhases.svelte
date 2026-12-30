<script lang="ts">
  // The roadmap: the phases of the design tree side by side, each with its goals and how far they are.
  import { laneName, roadmapOf, type Lane, type Phase, type Plan, type PlanCard } from "../../lib/design/plan";

  let { plan, card, oncard, onpart, ontree }: {
    plan: Plan; /** The card that is open beside this. */ card: string | null;
    oncard: (c: PlanCard, from: HTMLElement) => void; onpart: (id: string) => void; ontree: () => void;
  } = $props();
  const map = $derived(roadmapOf(plan));
  const finished = $derived(map.phases.filter(p => p.cards.length && p.done === p.cards.length));
  const next = $derived(map.phases.find(p => p.done < p.cards.length));
  const name = (p: Phase) => p.label || p.title;
  /** From nothing to completed, as three steps. */
  const STEP: Record<Lane, number> = { planned: 0, progress: 1, testing: 2, done: 3 };
  const step = (c: PlanCard) => c.lane ? STEP[c.lane] : 0;
  const ORDER: Lane[] = ["done", "testing", "progress", "planned"];
  const count = (cards: PlanCard[], l: Lane) => cards.filter(c => (c.lane ?? "planned") === l).length;
  // One block for each card while there is room to tell them apart, then one stretch for each step.
  const CELLS = 16, SHOWN = 5;
  let opened = $state(new Set<string>());
  const toggle = (id: string) => { const s = new Set(opened); if (!s.delete(id)) s.add(id); opened = s; };
</script>

{#if !map.phases.length}
  <div class="empty"><h2>No phases yet</h2><p>This view shows the phases of the design tree side by side, with how much of each is completed. Add parts such as “Phase 1: First playable” at the top of the tree, or ask for a roadmap in the project chat.</p><button onclick={ontree}>Open the design tree</button></div>
{:else}
  <div class="head">
    <div><h2>{map.total ? `${map.done} of ${map.total} cards completed` : "No cards in these phases yet"}</h2>
      <p>{finished.length ? `${finished.map(name).join(", ")} ${finished.length === 1 ? "is" : "are"} complete. ` : ""}{next ? `${name(next)} has ${next.cards.length - next.done} to go.` : ""}</p></div>
    <ul class="key" aria-label="Colors">{#each ORDER as l}<li><i class={l}></i>{laneName(l)}</li>{/each}</ul>
  </div>
  {#if !map.named}<p class="hint">These are the parts at the top of the design tree. To see a roadmap here, name them “Phase 1: …”, “Phase 2: …”, or ask for phases in the project chat.</p>{/if}
  <div class="phases">
    {#each map.phases as p (p.node.part.id)}
      <section class="phase" class:complete={p.cards.length > 0 && p.done === p.cards.length} aria-label={p.node.part.title}>
        <button class="title" title="Open it in the design tree" onclick={() => onpart(p.node.part.id)}>{#if p.label}<small>{p.label}</small>{/if}<strong>{p.title}</strong></button>
        <p class="for">{p.node.part.summary}</p>
        <div class="meter">
          <div class="bar" class:one={p.cards.length > CELLS} aria-hidden="true">
            {#each ORDER as l}{#if p.cards.length > CELLS}{#if count(p.cards, l)}<i class={l} style:flex-grow={count(p.cards, l)}></i>{/if}{:else}{#each { length: count(p.cards, l) } as _}<i class={l}></i>{/each}{/if}{/each}
          </div>
          <b>{p.cards.length ? `${p.done} of ${p.cards.length} completed` : "No cards yet"}</b>
        </div>
        {#each p.goals as g (g.node?.part.id ?? "")}
          {@const key = p.node.part.id + "/" + (g.node?.part.id ?? "")}
          {@const all = opened.has(key)}
          <div class="goal">
            {#if g.node}<button class="name" title="Open it in the design tree" onclick={() => onpart(g.node!.part.id)}><strong>{g.node.part.title}</strong><small class:all={g.cards.length > 0 && g.done === g.cards.length}>{g.cards.length ? `${g.done} of ${g.cards.length}` : "No cards yet"}</small></button>
            {:else if p.goals.length > 1}<div class="name"><strong>Other cards</strong><small>{g.done} of {g.cards.length}</small></div>{/if}
            {#if g.cards.length}<ul>
              {#each all ? g.cards : g.cards.slice(0, SHOWN) as c (c.id)}
                <li><button class="card {c.lane ?? 'planned'}" class:selected={card === c.id} data-card={c.id} onclick={e => oncard(c, e.currentTarget)}>
                  <span>{c.title}</span><span class="step"><span class="marks" aria-hidden="true">{#each { length: 3 } as _, i}<i class:on={i < step(c)}></i>{/each}</span><small>{laneName(c.lane)}</small></span></button></li>
              {/each}
            </ul>{/if}
            {#if g.cards.length > SHOWN}<button class="ghost more" aria-expanded={all} onclick={() => toggle(key)}>{all ? "Show fewer" : `Show ${g.cards.length - SHOWN} more`}</button>{/if}
          </div>
        {/each}
      </section>
    {/each}
  </div>
  {#if map.loose.length}
    <section class="loose"><h3>In no phase yet</h3>
      <div>{#each opened.has("loose") ? map.loose : map.loose.slice(0, 12) as c (c.id)}<button class:selected={card === c.id} data-card={c.id} onclick={e => oncard(c, e.currentTarget)}>{c.title} <small>{laneName(c.lane)}</small></button>{/each}
        {#if map.loose.length > 12}<button class="ghost" aria-expanded={opened.has("loose")} onclick={() => toggle("loose")}>{opened.has("loose") ? "Show fewer" : `Show ${map.loose.length - 12} more`}</button>{/if}</div></section>
  {/if}
{/if}

<style>
  button { min-height: 38px; border-radius: 10px; }
  .empty { max-width: 60ch; margin: 6vh auto; text-align: center; color: var(--muted); }
  .empty h2 { color: var(--text); font-size: 20px; }
  .head { display: flex; flex-wrap: wrap; align-items: flex-end; justify-content: space-between; gap: 8px 24px; margin-bottom: 18px; }
  .head h2 { margin: 0; font-size: 28px; line-height: 1.25; letter-spacing: -0.01em; }
  .head p { margin: 4px 0 0; color: var(--muted); }
  .key { display: flex; flex-wrap: wrap; gap: 6px 16px; margin: 0; padding: 0; list-style: none; color: var(--muted); font-size: 14px; }
  .key li { display: flex; align-items: center; gap: 7px; }
  .key i { width: 16px; height: 12px; border-radius: 3px; }
  .hint { margin: 0 0 16px; color: var(--muted); max-width: 90ch; }
  i { display: block; }
  i.done { background: var(--ok); }
  i.testing { background: color-mix(in srgb, var(--ok) 55%, var(--surface)); }
  i.progress { background: color-mix(in srgb, var(--ok) 25%, var(--surface)); }
  i.planned { background: color-mix(in srgb, var(--muted) 22%, var(--surface)); }

  .phases { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(270px, 100%), 1fr)); gap: 16px; align-items: start; }
  .phase { min-width: 0; padding: 16px 18px 18px; border: 1px solid var(--border); border-radius: 16px; background: var(--surface); }
  .phase.complete { border-color: var(--ok); }
  .title, .name, .card { display: grid; width: calc(100% + 16px); margin: 0 -8px; padding: 4px 8px; border: none; background: none; text-align: left; }
  button.title:hover, button.name:hover, .card:hover { background: var(--hover); }
  .title small { color: var(--muted); font-size: 13.5px; font-weight: 600; }
  .title strong { font-size: 20px; line-height: 1.3; font-weight: 650; overflow-wrap: anywhere; }
  .for { margin: 2px 0 14px; color: var(--muted); font-size: 14px; }
  .bar { display: flex; gap: 3px; height: 12px; }
  .bar i { flex: 1 1 0; min-width: 3px; border-radius: 3px; }
  .bar:empty { background: color-mix(in srgb, var(--muted) 22%, var(--surface)); border-radius: 3px; }
  .meter b { display: block; margin: 8px 0 12px; font-weight: 650; }
  .goal { border-top: 1px solid var(--border); padding: 8px 0 6px; }
  .name { grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 12px; min-height: 38px; border-radius: 10px; }
  .name strong { font-size: 15px; font-weight: 650; overflow-wrap: anywhere; }
  .name small { color: var(--muted); font-size: 13px; }
  .name .all { color: var(--ok); font-weight: 600; }
  ul { margin: 0; padding: 0; list-style: none; }
  .card { gap: 4px; padding-block: 7px; line-height: 1.35; font-size: 14.5px; }
  .card > span:first-child { overflow-wrap: anywhere; }
  .card.selected, .loose .selected { background: var(--selected); }
  .step { display: flex; align-items: center; gap: 9px; }
  .step small { color: var(--muted); font-size: 13px; }
  .marks { display: flex; gap: 3px; }
  .marks i { width: 16px; height: 6px; border-radius: 3px; background: color-mix(in srgb, var(--muted) 28%, var(--surface)); }
  .marks i.on { background: var(--ok); }
  .more { margin-left: -8px; padding: 0 8px; font-size: 13.5px; color: var(--muted); }
  .loose { margin-top: 18px; padding: 14px 18px 16px; border-radius: 16px; background: var(--sidebar); }
  .loose h3 { margin: 0 0 10px; font-size: 15px; }
  .loose div { display: flex; flex-wrap: wrap; gap: 8px; }
  .loose button { text-align: left; }
  .loose small { margin-left: 6px; color: var(--muted); }
</style>
