<script lang="ts">
  // One picture, opened large. The parent makes a new one of these for every picture and every version of it.
  import { untrack } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import Picture from "../../lib/design/Picture.svelte";
  import { isOutdated, SCOPES, VERDICTS, pictureState, type History, type Scope } from "../../lib/design/decisions";
  import { beside, isGame, markText, ROLES, shortHash, size, versions } from "../../lib/design/gallery";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { DesignRecord, Media } from "../../lib/design/types";
  import DecisionCard from "./DecisionCard.svelte";
  import DecisionForm from "./DecisionForm.svelte";
  import GalleryNotes from "./GalleryNotes.svelte";
  import GalleryViewer, { type Mode } from "./GalleryViewer.svelte";

  let { studio, project, media, used, h, at, of, onstep }: {
    studio: Studio; project: Project; media: Media; used: Map<string, DesignRecord[]>; h: History; at: number; of: number; onstep: (by: 1 | -1) => void;
  } = $props();
  const all = $derived(studio.snapshot?.media ?? []);
  const records = $derived(used.get(media.id) ?? []);
  const line = $derived(versions(media, all));
  const judged = $derived(pictureState(h, media));
  const past = $derived(h.list.filter(d => d.media && (d.media.id === media.id || d.media.sha256 === media.sha256)));

  // The versions of this picture come first, then the same item, then everything else.
  const others = $derived.by(() => {
    const near = new Set([...line, ...all.filter(m => used.get(m.id)?.some(r => records.includes(r)))]);
    near.delete(media);
    return { near: [...near], far: all.filter(m => m !== media && !near.has(m)) };
  });
  const first = untrack(() => line[line.indexOf(media) - 1] ?? line[line.indexOf(media) + 1] ?? others.near[0]);
  let otherId = $state(first?.id ?? "");
  const other = $derived(all.find(m => m.id === otherId && m !== media));
  let wanted = $state<Mode>(untrack(() => media.compareWith && first ? studio.recall<Mode>("visuals.mode", "one") : "one"));
  const canSlide = $derived(other?.kind === media.kind);
  const mode = $derived<Mode>(!other ? "one" : wanted === "slide" && !canSlide ? "side" : wanted);
  const MODES: [Mode, string][] = [["one", "One picture"], ["side", "Side by side"], ["slide", "Before and after"]];
  function look(m: Mode, id?: string) { if (id) otherId = id; if (!other) otherId = others.near[0]?.id ?? others.far[0]?.id ?? ""; wanted = m; studio.remember("visuals.mode", m); }
  // Whatever the files call the later one is "after", whichever is open.
  const flipped = $derived(!!other && line.includes(other) && line.indexOf(other) > line.indexOf(media));

  let viewer = $state<ReturnType<typeof GalleryViewer>>();
  let time = $state(0), shown = $state(false), marked = $state<string | null>(null);
  let top = $state<HTMLElement>();
  const marks = $derived(studio.entries("note", media.id).flatMap(n => n.data.at === undefined ? [] : [{ id: n.id, time: n.data.at }]).sort((a, b) => a.time - b.time));
  const jump = (id: string) => { marked = id; const n = marks.find(m => m.id === id); if (n) viewer?.seek(n.time); };
  function compare(id: string) { look("side", id); top?.scrollIntoView?.({ block: "start" }); }
  function show(id: string) { document.getElementById("decision-" + id)?.focus(); }
</script>

<div class="top" bind:this={top}>
  <button onclick={() => studio.go({ tab: "visuals" })}>All pictures</button>
  <span class="step"><button aria-label="Previous picture" disabled={of < 2} onclick={() => onstep(-1)}>←</button><span class="muted">{at} of {of}</span><button aria-label="Next picture" disabled={of < 2} onclick={() => onstep(1)}>→</button></span>
</div>
<h2>{media.title}</h2>
<p class="sub"><span class="muted">{ROLES[media.role]}{media.kind === "video" ? ", video" : ""}</span> <span class="mark">{markText(judged)}</span></p>

{#if isOutdated(judged)}
  <div class="changed" role="status">
    <strong>This is a new version.</strong>
    {#each Object.entries(judged.outdated) as [scope, d]}<p>{SCOPES[scope as Scope]}: marked “{VERDICTS[d.verdict]}” on version {shortHash(d.media!.sha256)}. That decision is kept, but it doesn't count for this file. Look at it and decide again.</p>{/each}
  </div>
{/if}

{#if all.length > 1}
  <div class="modes">
    <div role="group" aria-label="How to look at it" class="seg">{#each MODES as [m, name]}<button aria-pressed={mode === m} disabled={m === "slide" && !!other && !canSlide} onclick={() => look(m)}>{name}</button>{/each}</div>
    {#if mode !== "one"}
      <label><span class="muted">Compare with</span>
        <select bind:value={otherId}>
          {#if others.near.length}<optgroup label="Versions and the same item">{#each others.near as m}<option value={m.id}>{m.title} ({ROLES[m.role]})</option>{/each}</optgroup>{/if}
          {#if others.far.length}<optgroup label="Everything else">{#each others.far as m}<option value={m.id}>{m.title} ({ROLES[m.role]})</option>{/each}</optgroup>{/if}
        </select></label>
    {/if}
  </div>
{/if}
<GalleryViewer bind:this={viewer} {studio} {media} {other} {mode} {flipped} bind:time bind:shown {marks} {marked} onmark={jump} {onstep} />

<div class="columns">
  <section aria-label="Your decision">
    <h3>Decide about this version</h3>
    <DecisionForm {studio} {project} subject={media.id} {media} record={records.length === 1 ? records[0].id : undefined} blocked={shown ? "" : "The file has to be on screen before you can judge it."} />
  </section>
  <section aria-label="Notes"><GalleryNotes {studio} {project} {media} {time} bind:marked onseek={t => viewer?.seek(t)} /></section>
</div>

{#if past.length}
  <section class="wide"><h3>Decisions about this picture</h3><div class="cards">{#each past as d (d.id)}<DecisionCard {studio} {project} decision={d} history={h} plain onshow={show} />{/each}</div></section>
{/if}

<section class="wide">
  <h3>Concept beside the game</h3>
  {#each records.slice(0, 12) as r (r.id)}
    {@const pair = beside(r, all, used)}
    <h4><button class="link" onclick={() => studio.openId(r.id)}>{r.title}</button> <span class="muted">{r.kind}</span></h4>
    <div class="pairs">
      {#each [{ name: "Concept", list: pair.concept, none: "No concept picture yet" }, { name: "In the game", list: pair.game, none: "No in-game picture yet" }] as side}
        <div><p class="muted side">{side.name}</p>
          {#each side.list as m (m.id)}
            <div class="thumb"><button class="art" aria-label="Open {m.title}" aria-current={m === media ? "true" : undefined} onclick={() => studio.go({ tab: "visuals", subject: m.id })}><Picture {studio} media={m} /></button>
              <span>{m.title}</span>{#if m !== media}<button onclick={() => compare(m.id)}>Compare</button>{:else}<span class="muted">Open now</span>{/if}</div>
          {:else}<div class="missing">{side.none}</div>{/each}
        </div>
      {/each}
    </div>
  {:else}<p class="muted">The files don't say what this picture shows, so there is nothing to put beside it. {isGame(media) ? "" : "No in-game picture yet."}</p>{/each}
  {#if records.length > 12}<p class="muted">And {records.length - 12} more items use this picture.</p>{/if}
</section>

<section class="wide">
  <h3>About this file</h3>
  <dl>
    <dt>Origin</dt><dd>{media.origin ?? "Not recorded"}</dd>
    <dt>Files</dt><dd>{studio.snapshot?.label}</dd>
    <dt>Version</dt><dd><span class="mono" title={media.sha256}>{shortHash(media.sha256)}</span></dd>
    <dt>Size</dt><dd>{size(media.bytes)}</dd>
    <dt>Path</dt><dd class="mono path">{media.path}</dd>
    <dt>Used by</dt><dd>{#each records as r, i}{i ? ", " : ""}<button class="link" onclick={() => studio.openId(r.id)}>{r.title}</button>{:else}Nothing names it{/each}</dd>
    {#if line.length > 1}<dt>Versions</dt><dd>{#each line as m, i}{i ? ", then " : ""}{#if m === media}<b>{m.title}</b>{:else}<button class="link" onclick={() => studio.go({ tab: "visuals", subject: m.id })}>{m.title}</button>{/if}{/each}</dd>{/if}
  </dl>
</section>

<style>
  .top { display: flex; justify-content: space-between; align-items: center; gap: 12px; margin-bottom: 18px; }
  .top button { min-height: 36px; border-radius: 10px; }
  .step { display: flex; align-items: center; gap: 10px; }
  h2 { font-size: 26px; margin: 0; }
  h3 { font-size: 17px; margin: 0 0 14px; }
  h4 { font-size: 15px; margin: 18px 0 8px; }
  h4 span { font-weight: 400; }
  .sub { margin: 4px 0 18px; font-size: 15px; }
  .mark { margin-left: 10px; }
  .changed { margin: 0 0 18px; padding: 14px 18px; border: 1px solid var(--warn); border-radius: 12px; background: var(--surface); }
  .changed p { margin: 4px 0 0; }
  .modes { display: flex; flex-wrap: wrap; gap: 10px 18px; align-items: center; margin-bottom: 14px; }
  .seg { display: flex; gap: 4px; flex-wrap: wrap; }
  .seg button { min-height: 36px; border-radius: 10px; }
  .seg [aria-pressed="true"] { background: var(--nav-active); color: var(--nav-active-text); }
  .modes label { display: flex; align-items: center; gap: 10px; flex: 1; min-width: 220px; max-width: 460px; }
  .modes label span { flex: none; }
  .modes select { min-height: 36px; border-radius: 10px; min-width: 0; }
  .columns { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 330px), 1fr)); gap: 32px 40px; margin-top: 34px; }
  .wide { margin-top: 40px; }
  .cards { display: grid; gap: 14px; }
  .pairs { display: grid; grid-template-columns: 1fr 1fr; gap: 22px; }
  .side { margin: 0 0 8px; font-size: 14px; }
  .thumb { display: flex; align-items: center; gap: 12px; margin-bottom: 12px; flex-wrap: wrap; }
  .art { flex: none; width: 148px; height: 104px; padding: 0; border-radius: 11px; overflow: hidden; }
  .art[aria-current] { border-color: var(--accent); }
  .missing { min-height: 104px; display: grid; place-items: center; text-align: center; padding: 12px; border: 1px dashed var(--border); border-radius: 11px; color: var(--muted); }
  dl { display: grid; grid-template-columns: 110px minmax(0, 1fr); gap: 8px 18px; margin: 0; font-size: 14.5px; }
  dt { color: var(--muted); } dd { margin: 0; overflow-wrap: anywhere; }
  .path { font-size: 13px; }
  .link { border: none; background: none; padding: 0; font: inherit; text-decoration: underline; text-underline-offset: 3px; text-decoration-color: var(--border); text-align: left; }
  .link:hover { background: none; color: var(--accent); }
  @container (max-width: 640px) { .pairs { gap: 14px; } .thumb { flex-direction: column; align-items: flex-start; gap: 6px; } .art { width: 100%; } h2 { font-size: 22px; } }
</style>
