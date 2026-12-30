<script lang="ts">
  // The Design Studio of one project: tabs, search, the reading panel and the inspector.
  import { onMount, tick, untrack } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import { Studio, type Tab } from "../../lib/design/studio.svelte";
  import DesignNav from "./DesignNav.svelte";
  import { trail } from "../../lib/back.svelte";
  import { planLink } from "../../lib/design/openPlan.svelte";
  import SearchBox from "./SearchBox.svelte";
  import Home from "./Home.svelte";
  import Plan from "./Plan.svelte";
  import Library from "./Library.svelte";
  import Encyclopedia from "./Encyclopedia.svelte";
  import Progression from "./Progression.svelte";
  import Economy from "./Economy.svelte";
  import Gallery from "./Gallery.svelte";
  import Quests from "./Quests.svelte";
  import Decisions from "./Decisions.svelte";
  import Delivery from "./Delivery.svelte";
  import Inspector from "./Inspector.svelte";
  import ImportPanel from "./ImportPanel.svelte";

  let { project }: { project: Project } = $props();
  // Each project has its own mounted studio (App.svelte keys on the project).
  // svelte-ignore state_referenced_locally
  const studio = new Studio(project.id);
  let importing = $state(false);
  let inspector = $state(studio.recall("inspector", true));
  let reading = $state<HTMLElement>();
  let body = $state<HTMLElement>();
  // In a narrow window the reading panel and the details scroll together.
  const scroller = () => body && getComputedStyle(body).display === "block" ? body : reading;
  const tab = $derived(studio.place.tab);
  const VIEWS = { home: Home, plan: Plan, library: Library, encyclopedia: Encyclopedia, progression: Progression, economy: Economy, visuals: Gallery, quests: Quests, decisions: Decisions, delivery: Delivery };
  const View = $derived(VIEWS[tab]);
  // The plan needs no imported files, so it never waits for them.
  const shows = $derived(!!studio.snapshot || tab === "plan");

  // A link from the feature list. The Plan opens the card or part itself.
  $effect(() => { if (planLink.to?.projectId === project.id) untrack(() => studio.go({ tab: "plan" })); });

  // Council's Back button. It goes there before the place is reported, so that the old one is no step of its own.
  $effect(() => {
    const to = trail.toPlace;
    if (to?.projectId !== project.id) return;
    untrack(() => { trail.toPlace = null; studio.go(to.place); });
  });
  $effect(() => {
    const mine = { projectId: project.id, place: studio.place };
    trail.studio = mine;
    return () => { if (trail.studio === mine) trail.studio = null; };
  });

  onMount(() => { void studio.open(); return () => studio.close(); });

  // Each tab comes back where it was left.
  const at = (t: Tab) => "scroll." + t;
  $effect(() => {
    const t = tab;
    if (!shows || !reading) return;
    const target = studio.place.subject ? 0 : untrack(() => studio.recall(at(t), 0));
    void tick().then(() => { const el = scroller(); if (el) el.scrollTop = target; });
  });
  let saving: ReturnType<typeof setTimeout> | undefined;
  function scrolled() {
    clearTimeout(saving);
    const t = tab, top = scroller()?.scrollTop ?? 0;
    if (!studio.place.subject) saving = setTimeout(() => studio.remember(at(t), top), 250);
  }
</script>

<section class="studio" aria-label="Design Studio">
  <header>
    <h1>{studio.snapshot?.project ?? project.name} Design</h1>
    {#if shows || !studio.loading}<DesignNav {studio} />{/if}
    {#if studio.snapshot}<SearchBox {studio} />{/if}
    <!-- Without something open there is nothing to detail, and the page gets the whole width. -->
    {#if studio.snapshot && studio.place.subject}<button class="ghost" aria-pressed={inspector} onclick={() => { inspector = !inspector; studio.remember("inspector", inspector); }}>Details</button>{/if}
    <button class="ghost" title={studio.snapshot ? "Bring in the folder's changes, or open an earlier version" : undefined} onclick={() => (importing = true)}>{studio.snapshot ? "Update" : "Import"}</button>
  </header>
  {#if studio.error}<div class="error-box">{studio.error} <button class="ghost" onclick={() => studio.load()}>Try again</button></div>{/if}
  {#if importing}<ImportPanel {studio} {project} onclose={() => (importing = false)} />{/if}
  {#if shows}
    <div class="body" bind:this={body} onscroll={scrolled}>
      <div class="reading" bind:this={reading} onscroll={scrolled}><View {studio} {project} /></div>
      {#if inspector && studio.snapshot && studio.place.subject}<aside aria-label="Details"><Inspector {studio} {project} /></aside>{/if}
    </div>
  {:else if studio.loading}<p class="muted empty">Opening the design files…</p>
  {:else if !studio.error}
    <div class="empty">
      <h2>No design files yet</h2>
      <p>Import a folder with your game's design pages, recipes, art and studies. Council keeps its own copy, changes nothing in the folder and never writes back.</p>
      <button class="primary" onclick={() => (importing = true)}>Choose a folder</button>
    </div>
  {/if}
</section>

<style>
  .studio { height: 100%; display: flex; flex-direction: column; min-height: 0; container-type: inline-size; }
  header { flex: none; display: flex; align-items: center; gap: 8px; padding: 0 24px; background: var(--sidebar); border-bottom: 1px solid var(--border); }
  header > button { flex: none; }
  /* The bar above already names the project and Design. */
  h1 { position: absolute; width: 1px; height: 1px; margin: 0; overflow: hidden; clip-path: inset(50%); }
  button[aria-pressed="true"] { background: var(--selected); }
  .body { flex: 1; min-height: 0; display: grid; grid-template-columns: minmax(0, 1fr); grid-auto-flow: column; grid-auto-columns: 320px; }
  .reading { overflow: auto; min-width: 0; padding: 24px 28px 64px; }
  aside { overflow: auto; border-left: 1px solid var(--border); background: var(--surface); padding: 20px; }
  .empty { max-width: 560px; margin: 12vh auto 0; padding: 0 24px; }
  .error-box { margin: 12px 24px 0; }
  /* Search gets a row of its own before the places run out of room. */
  @container (max-width: 1020px) {
    header { flex-wrap: wrap; padding: 0 14px; row-gap: 0; }
    header > button { margin-bottom: 10px; }
  }
  @container (max-width: 860px) {
    .body { display: block; overflow: auto; }
    .reading { overflow: visible; padding: 16px 14px 32px; }
    aside { border-left: none; border-top: 1px solid var(--border); }
  }
</style>
